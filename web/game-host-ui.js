import { uiImageUrl } from './game-host-ui-images.js';
import { CollectionTouch, WidgetDevices, WIDGET, widgetTag } from './game-host-widgets.js';
// DOM/device adapter for Rust's resolved UI. This module never resolves authored
// layout or maps controls to game actions; those operations belong to Wasm.
const measuredFonts = new Map();
const UI = 'engine.ui@1';
const LAYOUT = 'engine.ui_layout@1';
const CONTROL = 'engine.ui_control@1';
const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
const consume = (event) => {
  event.preventDefault?.();
  event.stopPropagation?.();
};
const rgba = (color) =>
  `rgba(${color
    .slice(0, 3)
    .map((v) => Math.round(clamp(v, 0, 1) * 255))
    .join(',')},${clamp(color[3], 0, 1)})`;
const emptyReport = () => ({ viewport: [1, 1], elements: {}, focus_order: [], diagnostics: [] });

// Font records have no runtime/host ownership. Delayed completion may populate
// the immutable family cache, but it cannot report an error to a replaced host.
function measuredFont(fontFamily, simulation) {
  let record = measuredFonts.get(fontFamily);
  if (record) return record;
  if (!simulation?.ui_font_data || !globalThis.FontFace || !document.fonts)
    throw new Error('Measured text requires this runtime font data and the FontFace API');
  if (measuredFonts.size >= 8)
    throw new Error('Measured font cache exceeds eight runtime families');
  // Copy the data while the candidate is alive. The promise never reads a Wasm
  // owner after await, because cancellation can free that candidate meanwhile.
  const sources = [false, true].map((italic) => new Uint8Array(simulation.ui_font_data(italic)));
  const fonts = document.fonts;
  record = { ready: false, error: null, promise: null };
  measuredFonts.set(fontFamily, record);
  record.promise = Promise.resolve()
    .then(() =>
      Promise.all(
        sources.map((bytes, index) =>
          new FontFace(fontFamily, bytes, {
            weight: '100 900',
            style: index === 1 ? 'italic' : 'normal',
          }).load(),
        ),
      ),
    )
    .then((loaded) => {
      for (const face of loaded) fonts.add(face);
      record.ready = true;
    })
    .catch((error) => {
      record.error = error;
      throw error;
    });
  // Synchronous painting observes errors on its next current-owner render;
  // candidate admission awaits the original promise and rejects immediately.
  record.promise.catch(() => {});
  return record;
}

export async function prepareMeasuredUiFonts(simulation, { signal } = {}) {
  if (!simulation?.ui_layout) return;
  const report = JSON.parse(
    simulation.ui_layout(JSON.stringify({ viewport: [1024, 768], scroll: {} })),
  );
  const families = new Set(
    Object.values(report.elements).flatMap((element) => {
      const texts = [
        element.text,
        ...(element.collection?.cells || []).flatMap((cell) =>
          [cell.presentation, ...(cell.buttons || []).map((button) => button.presentation)].flatMap(
            (presentation) => (presentation?.texts || []).map((part) => part.text),
          ),
        ),
      ];
      return texts.filter((text) => text && !text.shaped).map((text) => text.font);
    }),
  );
  const ready = Promise.all(
    [...families].map((family) => measuredFont(family, simulation).promise),
  );
  if (!signal) return ready;
  if (signal.aborted) throw new DOMException('Font admission was superseded', 'AbortError');
  let abort;
  const cancelled = new Promise((_, reject) => {
    abort = () => reject(new DOMException('Font admission was superseded', 'AbortError'));
    signal.addEventListener('abort', abort, { once: true });
  });
  try {
    await Promise.race([ready, cancelled]);
  } finally {
    signal.removeEventListener('abort', abort);
  }
}

export class GameHostUi {
  constructor(layer, { pulse, unlock, onError }) {
    this.layer = layer;
    // Negative authored layers still belong above the game canvas.
    if (layer?.style) layer.style.isolation = 'isolate';
    this.pulse = pulse;
    this.unlock = unlock;
    this.onError = onError;
    this.nodes = new Map();
    this.widgets = new WidgetDevices(this);
    this.collectionTouch = new CollectionTouch(this);
    // Cache only values this adapter has written, never authored/layout state.
    // Every render still obtains a fresh Rust report, including at the same tick.
    this.nodeValues = new WeakMap();
    this.controlSignatures = new Map();
    this.focusIds = new Set();
    this.scrollTargets = new Map();
    this.pointers = new Map();
    this.pending = new Map();
    this.keyHolds = new Map();
    this.scroll = {};
    this.report = emptyReport();
    this.scene = null;
    this.simulation = null;
    this.enabled = false;
    this.hovered = null;
    this.focused = null;
    this.focusState = {};
    this.popupState = {};
    this.popupPoint = null;
    this.navigationScroll = null;
    this.padNavigation = new Map();
    this.suppressClick = new Set();
    this.rejectedControls = 0;
    this.dragState = {};
    this.dragFeedback = null;
    this.dragQueue = [];
    this.dragPoint = null;
    this.dragBlocked = false;
    this.dragDrainTick = null;
    // Observe the physical pointer independently of DOM interception. Rust's
    // compact surfaces decide whether a passive descendant or control owns it.
    // Capture runs before UI controls and native widgets stop propagation.
    globalThis.window?.addEventListener(
      'pointermove',
      (event) => {
        this.popupPoint =
          this.enabled && event.pointerType !== 'touch' ? this.dragCoordinates(event) : null;
        if (this.simulation) this.transitionPopup();
      },
      true,
    );
    globalThis.window?.addEventListener(
      'pointerout',
      (event) => {
        if (event.relatedTarget !== null) return;
        this.popupPoint = null;
        if (this.simulation) this.transitionPopup();
      },
      true,
    );
    globalThis.window?.addEventListener(
      'pointerdown',
      (event) => {
        if (event.pointerType !== 'touch') return;
        if (this.collectionTouch.state.phase === 'coast') this.collectionTouch.cancel();
        this.popupPoint = null;
        if (this.simulation) this.transitionPopup();
      },
      true,
    );
  }
  setEnabled(enabled) {
    if (this.enabled && !enabled) this.clearInput();
    this.enabled = enabled;
  }
  clearInput(cancelDrag = true) {
    this.collectionTouch.cancel(!cancelDrag);
    this.dragPoint = null;
    if (cancelDrag && this.dragState.source) this.transitionDrag({ kind: 'cancel' });
    this.hovered = null;
    this.popupPoint = null;
    // Remove ownership before releasePointerCapture: lostcapture can dispatch
    // synchronously, and it must never cancel a different/new owner.
    const pointers = [...this.pointers];
    this.pointers.clear();
    this.widgets.clear();
    this.pending.clear();
    this.keyHolds.clear();
    this.padNavigation.clear();
    this.suppressClick.clear();
    this.focusState = {};
    this.focus(null, true, true, true);
    this.popupState = {};
    this.navigationScroll = null;
    for (const [pointer, owner] of pointers) {
      this.resetStick(owner.entity);
      try {
        this.nodes.get(owner.entity)?.releasePointerCapture?.(pointer);
      } catch {}
    }
  }
  reset() {
    // A replaced runtime may already be freed. Drop old device work without
    // asking it to publish cancellation into the newly admitted session.
    this.clearInput(false);
    this.widgets.reset();
    this.paintDragFeedback(null);
    this.dragState = {};
    this.dragQueue = [];
    this.dragPoint = null;
    this.dragBlocked = false;
    this.dragDrainTick = null;
    this.focusState = {};
    for (const node of this.nodes.values()) node.remove();
    this.nodes.clear();
    this.nodeValues = new WeakMap();
    this.controlSignatures.clear();
    this.focusIds.clear();
    this.scrollTargets.clear();
    this.scroll = {};
    this.report = emptyReport();
    this.scene = null;
    this.simulation = null;
    this.rejectedControls = 0;
  }
  state() {
    return {
      ...structuredClone(this.report),
      focused: this.focused,
      active_pointers: this.pointers.size,
      pending_controls: this.pending.size,
      rejected_controls: this.rejectedControls,
      pending_edits: this.widgets.pending.size,
      rejected_edits: this.widgets.rejected,
      drag: structuredClone(this.dragState),
      collection_touch: structuredClone(this.collectionTouch.state),
      drag_feedback: structuredClone(this.dragFeedback),
      pending_drag_messages: this.dragQueue.length,
      popup: structuredClone(this.popupState),
    };
  }
  render(scene, simulation, projectWorldPoints = null, alpha = 1) {
    // Hiding, disabling or replacing a DOM node can synchronously dispatch blur.
    // Those device notifications must not issue Clear against the new report
    // before shared reconciliation restores a closing scope's saved focus.
    this.rendering = true;
    try {
      return this.renderObservation(scene, simulation, projectWorldPoints, alpha);
    } finally {
      this.rendering = false;
    }
  }
  renderObservation(scene, simulation, projectWorldPoints, alpha) {
    if (
      (this.scene && this.scene.id !== scene.id) ||
      (this.simulation && this.simulation !== simulation)
    )
      this.reset();
    this.scene = scene;
    this.simulation = simulation;
    this.scroll = Object.fromEntries(
      Object.entries(this.scroll).filter(
        ([id]) => scene.entities[id]?.components[LAYOUT]?.overflow === 'scroll',
      ),
    );
    const hasUi = Object.values(scene.entities).some((entity) => entity.components[UI]);
    if (hasUi && !simulation?.ui_layout)
      throw new Error('This runtime does not provide the Rust UI layout capability');
    const request = JSON.stringify({
      viewport: [
        clamp(this.layer.clientWidth || 1, 1, 32768),
        clamp(this.layer.clientHeight || 1, 1, 32768),
      ],
      scroll: this.scroll,
    });
    let projections = {};
    if (hasUi && simulation.ui_world_anchor_points && projectWorldPoints) {
      const points = Object.entries(JSON.parse(simulation.ui_world_anchor_points(alpha)));
      const present = points.filter(([, point]) => point !== null);
      const projected = present.length ? projectWorldPoints(present.map(([, point]) => point)) : [];
      projections = Object.fromEntries(points.map(([id]) => [id, null]));
      present.forEach(([id], index) => {
        projections[id] = projected[index]?.slice(0, 2) ?? null;
      });
    }
    const previousLifetimes = this.report.routing?.lifetimes;
    this.report = !hasUi
      ? emptyReport()
      : JSON.parse(
          simulation.ui_layout_projected
            ? simulation.ui_layout_projected(request, JSON.stringify(projections))
            : simulation.ui_layout(request),
        );
    if (
      this.dragDrainTick !== null &&
      this.dragQueue.length === 0 &&
      simulation.current_tick?.() !== this.dragDrainTick
    ) {
      this.transitionDrag({ kind: 'synchronize' });
      this.dragDrainTick = null;
    }
    this.collectionTouch.frame();
    this.flushDragPoint();
    if (this.dragState.source) this.transitionDrag({ kind: 'reconcile' });
    this.focusIds = new Set(this.report.focus_order);
    if (
      this.hovered &&
      previousLifetimes &&
      previousLifetimes[this.hovered] !== this.report.routing?.lifetimes?.[this.hovered]
    )
      this.hovered = null;
    // Resolve scope/lifetime focus before sampling tooltip activation. DOM focus
    // is reconciled again after new nodes exist below.
    if (this.report.routing && Object.keys(this.report.popups || {}).length)
      this.transitionFocus({ kind: 'reconcile' });
    this.transitionPopup();
    // All controls are sibling DOM nodes. Stable ranks preserve Rust's paint/hit
    // order even when a lower UUID is spawned or its device node is recreated.
    const stackOrder = new Map(
      Object.entries(this.report.elements)
        .sort(([leftId, left], [rightId, right]) =>
          left.z_index !== right.z_index
            ? left.z_index - right.z_index
            : leftId < rightId
              ? -1
              : leftId > rightId
                ? 1
                : 0,
        )
        .map(([id], index) => [id, index]),
    );
    this.scrollTargets.clear();
    const alive = new Set();
    for (const [id, resolved] of Object.entries(this.report.elements)) {
      const entity = scene.entities[id],
        ui = entity?.components[UI];
      if (!ui) continue;
      alive.add(id);
      const control = entity.components[CONTROL];
      const signature = control ? JSON.stringify(control) : null;
      if (this.controlSignatures.has(id) && this.controlSignatures.get(id) !== signature)
        this.cancelEntity(id);
      this.controlSignatures.set(id, signature);
      const widget = entity.components[WIDGET];
      const tag = widgetTag(widget) || (ui.kind === 'button' || control ? 'BUTTON' : 'DIV');
      let node = this.nodes.get(id);
      const reincarnated =
        previousLifetimes && previousLifetimes[id] !== this.report.routing?.lifetimes?.[id];
      if (node && (node.tagName !== tag || reincarnated)) {
        this.cancelEntity(id);
        node.remove();
        this.nodes.delete(id);
        node = null;
      }
      if (!node) {
        node = this.createNode(id, tag);
        this.nodes.set(id, node);
        this.layer.append(node);
      }
      const state = entity.components['engine.ui_state@1'];
      const visual = resolved.visual;
      const preview = resolved.visual_preview;
      const pressed = [...this.pointers.values(), ...this.keyHolds.values()].some(
        (owner) => owner.entity === id,
      );
      const paint = visual
        ? visual.disabled
          ? visual.disabled_paint
          : pressed
            ? visual.pressed
            : this.focused === id
              ? visual.focused
              : this.hovered === id
                ? visual.hover
                : visual.normal
        : null;
      let textReport = resolved.text;
      if (paint && textReport && paint.color.some((v, i) => v !== visual.normal.color[i])) {
        textReport = structuredClone(textReport);
        for (const fragment of [
          ...textReport.fragments,
          ...(textReport.shaped?.glyphs || []),
          ...(textReport.shaped?.decorations || []),
        ]) {
          if (fragment.color.every((v, i) => v === visual.normal.color[i]))
            fragment.color = paint.color;
        }
      }
      this.write(
        node,
        'property',
        'className',
        `game-ui-element game-ui-${ui.kind}${control ? ` game-ui-control game-ui-${control.kind}` : ''}`,
      );
      this.write(node, 'property', 'hidden', !resolved.visible);
      if (widget)
        this.widgets.render(
          id,
          node,
          widget,
          resolved.widget,
          preview?.text ?? resolved.localization?.text ?? state?.text ?? ui.text,
          resolved.interactive,
        );
      else
        this.writeText(
          node,
          textReport,
          preview?.text ?? resolved.localization?.text ?? state?.text ?? ui.text,
          simulation,
        );
      this.write(node, 'dataset', 'action', ui.action || '');
      this.write(node, 'dataset', 'control', control?.kind || '');
      this.write(node, 'dataset', 'focused', String(this.focused === id));
      this.write(node, 'property', 'tabIndex', this.enabled && this.focusIds.has(id) ? 0 : -1);
      if (tag === 'BUTTON') {
        this.write(node, 'property', 'type', 'button');
        this.write(node, 'property', 'disabled', !this.enabled || !resolved.interactive);
      }
      this.writeGeometry(node, resolved);
      this.writeColor(node, 'color', preview?.color ?? paint?.color ?? ui.color);
      this.writeColor(
        node,
        'background',
        preview?.background ?? paint?.background ?? ui.background,
      );
      this.write(node, 'style', 'outline', visual ? 'none' : '');
      this.write(node, 'style', 'filter', visual ? 'none' : '');
      this.write(
        node,
        'style',
        'fontSize',
        `${preview?.font_size ?? visual?.font_size ?? ui.font_size}px`,
      );
      this.write(
        node,
        'style',
        'boxShadow',
        paint ? `inset 0 0 0 ${paint.border_width}px ${rgba(paint.border_color)}` : '',
      );
      this.writeProgress(node, resolved.progress);
      this.writeImage(node, resolved.image, simulation);
      this.write(node, 'style', 'zIndex', String(stackOrder.get(id)));
      const scrollTarget = this.scrollTarget(id);
      this.write(
        node,
        'style',
        'pointerEvents',
        this.enabled &&
          !this.tooltipMember(id) &&
          this.eligible(id) &&
          resolved.visible &&
          (resolved.interactive || resolved.drag_source || resolved.drop_target || scrollTarget)
          ? 'auto'
          : 'none',
      );
      if (entity.components[LAYOUT]?.overflow === 'scroll') this.scroll[id] = [...resolved.scroll];
      if (
        !this.eligible(id) ||
        !resolved.visible ||
        (!resolved.interactive && !resolved.drag_source && !resolved.drop_target && !scrollTarget)
      )
        this.cancelEntity(id, this.eligible(id));
    }
    for (const [id, node] of this.nodes)
      if (!alive.has(id)) {
        this.cancelEntity(id);
        node.remove();
        this.nodes.delete(id);
        this.controlSignatures.delete(id);
        this.widgets.forget(id);
        delete this.scroll[id];
      }
    if (this.report.routing) this.transitionFocus({ kind: 'reconcile' });
    else if (this.focused && !this.focusIds.has(this.focused)) this.focus(null);
  }
  transitionFocus(command) {
    if (!this.simulation?.ui_focus)
      throw new Error('This runtime does not provide shared UI focus routing');
    const result = JSON.parse(
      this.simulation.ui_focus(
        JSON.stringify({
          report: {
            focus_order: this.report.focus_order,
            routing: this.report.routing,
            rectangles: Object.fromEntries(
              Object.entries(this.report.elements).map(([id, element]) => [id, element.rect]),
            ),
          },
          state: this.focusState,
          command,
        }),
      ),
    );
    this.focusState = result.state;
    this.focus(result.focused, true, true);
    return Boolean(result.focused);
  }

  tooltipMember(id) {
    return Object.values(this.report.popups || {}).some(
      (popup) => popup.declaration.mode === 'tooltip' && popup.members.includes(id),
    );
  }
  transitionPopup() {
    if (!Object.keys(this.report.popups || {}).length) {
      this.popupState = {};
      return;
    }
    if (!this.simulation?.ui_popup)
      throw new Error('This runtime does not provide shared UI popup routing');
    const result = JSON.parse(
      this.simulation.ui_popup(
        JSON.stringify({
          report: {
            popups: this.report.popups,
            hover_surfaces: this.report.popup_hover_surfaces || {},
          },
          state: this.popupState,
          sample: {
            elapsed_ms: Math.floor(performance.now()),
            hovered: null,
            focused: this.enabled ? this.focused : null,
            pointer: this.enabled ? this.popupPoint : null,
          },
        }),
      ),
    );
    this.popupState = result.state;
    // Placement, eligibility, delay and lifetime decisions all come from Rust.
    for (const [id, visible] of Object.entries(result.visibility))
      if (this.report.elements[id]) this.report.elements[id].visible = visible;
  }

  dragObservation(command = {}) {
    return {
      elements: Object.fromEntries(
        Object.entries(this.report.elements).map(([id, element]) => [
          id,
          {
            rect: element.rect,
            clip: element.clip,
            z_index: element.z_index,
            visible: element.visible,
            interactive: element.interactive === true,
            eligible: this.eligible(id),
            generation: this.report.routing?.lifetimes?.[id] ?? 0,
            source: element.drag_source ?? null,
            target: element.drop_target ?? null,
            collection:
              element.widget?.value.kind === 'collection'
                ? {
                    source: element.widget.value.value.source,
                    // Feedback and release share the same sampled destination cells.
                    // Compact observations never transport labels or the full declaration.
                    cells:
                      (command.kind === 'down' && command.entity === id) ||
                      (element.drop_target?.item_axis &&
                        (this.dragState.source || command.kind === 'up'))
                        ? this.widgets
                            .collectionView(id)
                            .cells.map(({ id, rect, disabled }) => ({ id, rect, disabled }))
                        : [],
                  }
                : null,
          },
        ]),
      ),
    };
  }
  transitionDrag(command) {
    if (!this.simulation?.ui_drag)
      throw new Error('This runtime does not provide shared UI drag routing');
    const invoke = (next) =>
      JSON.parse(
        this.simulation.ui_drag(
          JSON.stringify({
            report: this.dragObservation(next),
            state: this.dragState,
            command: next,
          }),
        ),
      );
    let result = invoke(command);
    const bytes = (messages) => new TextEncoder().encode(JSON.stringify(messages)).byteLength;
    // Keep one message and 4 KiB for terminal cancellation. Physical moves coalesce before
    // invoking Rust, while every emitted semantic message stays in FIFO order.
    if (
      command.kind !== 'cancel' &&
      (this.dragQueue.length + result.messages.length > 15 ||
        bytes([...this.dragQueue, ...result.messages]) > 8 * 1024)
    ) {
      result = invoke({ kind: 'cancel' });
      this.dragBlocked = true;
      this.onError(new Error('UI drag queue reached its bounded capacity; capture canceled'));
    }
    this.dragState = result.state;
    this.paintDragFeedback(result.feedback ?? null);
    this.dragQueue.push(...result.messages);
    if (!this.dragState.source) {
      this.dragPoint = null;
      for (const [pointer, owner] of this.pointers) {
        if (!owner.drag) continue;
        this.pointers.delete(pointer);
        try {
          this.nodes.get(owner.entity)?.releasePointerCapture?.(pointer);
        } catch {}
      }
    }
    return result;
  }
  paintDragFeedback(feedback) {
    this.dragFeedback = feedback;
    if (!feedback) {
      this.dragGhost?.remove();
      this.dragMarker?.remove();
      this.dragGhost = this.dragMarker = null;
      return;
    }
    const node = (kind) => {
      const element = document.createElement('div');
      element.dataset.dragFeedback = kind;
      element.setAttribute('aria-hidden', 'true');
      Object.assign(element.style, {
        position: 'absolute',
        pointerEvents: 'none',
        zIndex: '2147483647',
        boxSizing: 'border-box',
        overflow: 'hidden',
      });
      return element;
    };
    const place = (element, rect) =>
      Object.assign(element.style, {
        left: `${rect[0]}px`,
        top: `${rect[1]}px`,
        width: `${rect[2]}px`,
        height: `${rect[3]}px`,
      });
    this.dragGhost ??= node('ghost');
    this.dragGhost.textContent = feedback.caption;
    const font = this.simulation.ui_default_font_family();
    const fontReady = this.ensureMeasuredFont({ font }, this.simulation);
    Object.assign(this.dragGhost.style, {
      background: 'rgba(15,26,41,0.95)',
      color: 'white',
      font: `14px/1.2 "${font}"`,
      visibility: fontReady ? '' : 'hidden',
      fontOpticalSizing: 'none',
      padding: '4px',
      whiteSpace: 'nowrap',
    });
    place(this.dragGhost, feedback.ghost);
    if (feedback.target) {
      this.dragMarker ??= node('target');
      this.dragMarker.style.background = 'rgba(51,230,153,0.6)';
      place(this.dragMarker, feedback.target.marker);
      this.layer.appendChild(this.dragMarker);
    } else {
      this.dragMarker?.remove();
      this.dragMarker = null;
    }
    this.layer.appendChild(this.dragGhost);
  }
  dragCoordinates(event) {
    const rect = this.layer.getBoundingClientRect?.() || { left: 0, top: 0 };
    return [event.clientX - rect.left, event.clientY - rect.top];
  }
  flushDragPoint() {
    if (!this.dragPoint || !this.dragState.source) return;
    const command = this.dragPoint;
    this.dragPoint = null;
    this.transitionDrag(command);
  }
  dragMessages() {
    this.flushDragPoint();
    const messages = this.dragQueue;
    if (messages.length) this.dragDrainTick = this.simulation.current_tick?.() ?? null;
    this.dragQueue = [];
    this.dragBlocked = false;
    return messages;
  }
  modalActive() {
    return Boolean(this.enabled && this.report.routing?.active_modal);
  }
  eligible(id) {
    return !this.report.routing || this.report.routing.eligible_controls.includes(id);
  }
  writeProgress(node, progress) {
    const values = this.values(node);
    if (!progress) {
      values.progressNode?.remove();
      delete values.progressNode;
      return;
    }
    if (!values.progressNode) {
      values.progressNode = document.createElement('div');
      values.progressNode.style.position = 'absolute';
      values.progressNode.style.pointerEvents = 'none';
      node.prepend(values.progressNode);
    }
    if (values.progressNode.parentNode !== node) node.prepend(values.progressNode);
    const [x, y, width, height] = progress.rect;
    for (const [name, value] of Object.entries({
      left: `${x}px`,
      top: `${y}px`,
      width: `${width}px`,
      height: `${height}px`,
      background: rgba(progress.color),
    }))
      this.write(values.progressNode, 'style', name, value);
  }

  writeImage(node, image, simulation) {
    const values = this.values(node);
    if (!image) {
      values.imageNode?.remove();
      delete values.imageNode;
      delete values.imageSignature;
      delete values.imageTint;
      delete values.imageTintMatrix;
      delete values.imageSlices;
      return;
    }
    // Animated tint changes paint only; retain the bitmap and nine-slice DOM.
    const { tint, ...geometry } = image;
    const signature = JSON.stringify(geometry);
    if (values.imageSignature !== signature) {
      values.imageNode?.remove();
      const namespace = 'http://www.w3.org/2000/svg';
      const svg = document.createElementNS(namespace, 'svg');
      svg.setAttribute('aria-hidden', 'true');
      Object.assign(svg.style, {
        position: 'absolute',
        inset: '0',
        width: '100%',
        height: '100%',
        pointerEvents: 'none',
        overflow: 'hidden',
        zIndex: '-1',
      });
      node.style.isolation = 'isolate';
      const defs = document.createElementNS(namespace, 'defs');
      const bitmap = document.createElementNS(namespace, 'image');
      const imageId = `engine-ui-image-${node.dataset.entityId || node.id}`;
      bitmap.setAttribute('id', imageId);
      bitmap.setAttribute('href', uiImageUrl(simulation, image.texture));
      bitmap.setAttribute('width', image.size[0]);
      bitmap.setAttribute('height', image.size[1]);
      bitmap.setAttribute('style', 'image-rendering:pixelated');
      defs.append(bitmap);
      const filter = document.createElementNS(namespace, 'filter');
      const filterId = `${imageId}-tint`;
      filter.setAttribute('id', filterId);
      filter.setAttribute('color-interpolation-filters', 'sRGB');
      const matrix = document.createElementNS(namespace, 'feColorMatrix');
      matrix.setAttribute('type', 'matrix');
      filter.append(matrix);
      defs.append(filter);
      svg.append(defs);
      const slices = document.createElementNS(namespace, 'g');
      values.imageFilterId = filterId;
      values.imageTintMatrix = matrix;
      values.imageSlices = slices;
      delete values.imageTint;
      svg.append(slices);
      for (const quad of image.quads) {
        const slice = document.createElementNS(namespace, 'svg');
        ['x', 'y', 'width', 'height'].forEach((key, i) => slice.setAttribute(key, quad.rect[i]));
        slice.setAttribute('viewBox', quad.source.join(' '));
        slice.setAttribute('preserveAspectRatio', 'none');
        const use = document.createElementNS(namespace, 'use');
        use.setAttribute('href', `#${imageId}`);
        slice.append(use);
        slices.append(slice);
      }
      values.imageNode = svg;
      values.imageSignature = signature;
    }
    const tintSignature = tint.join(',');
    if (values.imageTint !== tintSignature) {
      const [r, g, b, a] = tint;
      values.imageTintMatrix.setAttribute(
        'values',
        `${r} 0 0 0 0 0 ${g} 0 0 0 0 0 ${b} 0 0 0 0 0 ${a} 0`,
      );
      if (tint.every((value) => value === 1)) values.imageSlices.removeAttribute('filter');
      else values.imageSlices.setAttribute('filter', `url(#${values.imageFilterId})`);
      values.imageTint = tintSignature;
    }
    // Text replacement may detach the bitmap. Restore it underneath text.
    if (values.imageNode.parentNode !== node) node.prepend(values.imageNode);
  }
  ensureMeasuredFont(report, simulation) {
    if (report.shaped) return true;
    const font = measuredFont(report.font, simulation);
    if (font.error) throw new Error(`Measured UI font could not load: ${font.error.message}`);
    return font.ready;
  }
  writeText(node, report, plain, simulation) {
    const values = this.values(node);
    if (!report) {
      if (values.textReport !== undefined) {
        delete values.textReport;
        delete values.property.textContent;
      }
      this.write(node, 'style', 'visibility', '');
      this.write(node, 'property', 'ariaLabel', plain);
      this.write(node, 'property', 'textContent', plain);
      return;
    }
    const ready = this.ensureMeasuredFont(report, simulation);
    this.write(node, 'style', 'visibility', ready ? '' : 'hidden');
    this.write(node, 'property', 'ariaLabel', report.plain_text);
    const signature = JSON.stringify(report);
    if (values.textReport === signature) return;
    // Render only Rust-provided runs and coordinates. No HTML parsing, browser
    // wrapping, DOM measurement or JavaScript simulation is involved.
    node.textContent = '';
    delete values.property.textContent;
    if (report.shaped) {
      this.writeShapedText(node, report);
      values.textReport = signature;
      return;
    }
    for (const fragment of report.fragments) {
      const span = document.createElement('span');
      span.textContent = fragment.text;
      span.ariaHidden = 'true';
      Object.assign(span.style, {
        position: 'absolute',
        left: `${fragment.position[0]}px`,
        top: `${fragment.position[1]}px`,
        width: `${fragment.size[0]}px`,
        height: `${fragment.size[1]}px`,
        lineHeight: `${fragment.size[1]}px`,
        fontFamily: `"${report.font}"`,
        // ttf-parser measures the font's default optical-size axis. Browser
        // optical sizing would otherwise change advances with CSS font size.
        fontOpticalSizing: 'none',
        fontSize: `${fragment.font_size}px`,
        fontWeight: fragment.bold ? '700' : '400',
        fontStyle: fragment.italic ? 'italic' : 'normal',
        textDecoration: fragment.underline ? 'underline' : 'none',
        color: rgba(fragment.color),
        whiteSpace: 'pre',
        letterSpacing: `${report.letter_spacing}px`,
        fontKerning: 'none',
        fontVariantLigatures: 'none',
        fontFeatureSettings: '"kern" 0, "liga" 0, "clig" 0, "calt" 0',
        direction: 'ltr',
        unicodeBidi: 'bidi-override',
        pointerEvents: 'none',
      });
      node.append(span);
    }
    values.textReport = signature;
  }
  writeShapedText(node, report) {
    // Paths and positions come from the same Rust font/shape report used by
    // native tools. No browser font lookup, text shaping or markup insertion.
    const namespace = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(namespace, 'svg');
    svg.setAttribute('aria-hidden', 'true');
    Object.assign(svg.style, {
      position: 'absolute',
      left: '0',
      top: '0',
      width: '100%',
      height: '100%',
      overflow: 'visible',
      pointerEvents: 'none',
    });
    for (const glyph of report.shaped.glyphs) {
      const path = document.createElementNS(namespace, 'path');
      path.setAttribute('d', report.shaped.paths[glyph.glyph]);
      path.setAttribute(
        'transform',
        `translate(${glyph.position[0]} ${glyph.position[1]}) scale(${glyph.scale} ${-glyph.scale})`,
      );
      path.setAttribute('fill', rgba(glyph.color));
      svg.append(path);
    }
    for (const decoration of report.shaped.decorations) {
      const rect = document.createElementNS(namespace, 'rect');
      ['x', 'y', 'width', 'height'].forEach((name, index) =>
        rect.setAttribute(name, decoration.rect[index]),
      );
      rect.setAttribute('fill', rgba(decoration.color));
      svg.append(rect);
    }
    node.append(svg);
  }
  values(node) {
    let values = this.nodeValues.get(node);
    if (!values) {
      values = { property: {}, dataset: {}, style: {}, colors: {}, geometry: null };
      this.nodeValues.set(node, values);
    }
    return values;
  }
  write(node, group, key, value) {
    const previous = this.values(node)[group];
    if (Object.hasOwn(previous, key) && previous[key] === value) return;
    if (group === 'style' && key.startsWith('--')) node.style.setProperty?.(key, value);
    else (group === 'property' ? node : node[group])[key] = value;
    previous[key] = value;
  }
  writeColor(node, key, color) {
    const colors = this.values(node).colors;
    if (colors[key]?.every((value, index) => value === color[index])) return;
    this.write(node, 'style', key, rgba(color));
    // Keep primitive copies: callers may mutate the same component arrays.
    colors[key] = [...color];
  }
  writeGeometry(node, resolved) {
    const values = this.values(node);
    if (
      values.geometry &&
      resolved.rect.every((v, i) => v === values.geometry[i]) &&
      resolved.clip.every((v, i) => v === values.geometry[i + 4])
    )
      return;
    const [x, y, w, h] = resolved.rect,
      [cx, cy, cw, ch] = resolved.clip;
    const style = {
      left: `${x}px`,
      top: `${y}px`,
      width: `${w}px`,
      height: `${h}px`,
      right: 'auto',
      bottom: 'auto',
      transform: '',
      // Rust supplies both rectangles. CSS only applies that clipping result.
      clipPath: `inset(${Math.max(0, cy - y)}px ${Math.max(0, x + w - cx - cw)}px ${Math.max(0, y + h - cy - ch)}px ${Math.max(0, cx - x)}px)`,
    };
    for (const [key, value] of Object.entries(style)) this.write(node, 'style', key, value);
    values.geometry = [...resolved.rect, ...resolved.clip];
  }
  createNode(id, tag) {
    const node = document.createElement(tag);
    node.dataset.entityId = id;
    // Detached DOM nodes may still receive queued click/capture events. Bind the
    // listener to this exact node, not just a UUID reused by a later scene.
    const listen = (type, handler, options) =>
      node.addEventListener(
        type,
        (event) => {
          if (this.nodes.get(id) !== node) {
            consume(event);
            return;
          }
          handler(event);
        },
        options,
      );
    listen('pointerenter', () => {
      this.hovered = id;
    });
    listen('pointerleave', () => {
      if (this.hovered === id) this.hovered = null;
    });
    listen('focus', () => {
      if (this.rendering) return;
      if (this.enabled) this.focus(id, false);
    });
    listen('blur', () => {
      if (this.rendering) return;
      if (this.focused === id) this.focus(null, false);
      for (const [key, owner] of this.keyHolds)
        if (owner.entity === id) {
          this.keyHolds.delete(key);
          this.pending.delete(key);
        }
    });
    if (this.scene?.entities[id]?.components[WIDGET]) {
      this.widgets.bind(id, node, listen);
      return node;
    }
    listen('click', (event) => {
      consume(event);
      if (this.suppressClick.delete(id)) return;
      if (!this.scene?.entities[id]?.components[CONTROL]) this.activate(id);
    });
    listen('pointerdown', (event) => this.pointerDown(id, event));
    listen('pointermove', (event) => this.pointerMove(event));
    listen('pointerup', (event) => this.pointerEnd(event, false));
    listen('pointercancel', (event) => this.pointerEnd(event, true));
    listen('lostpointercapture', (event) => this.pointerEnd(event, true));
    listen(
      'wheel',
      (event) => {
        consume(event);
        if (!this.enabled || !this.eligible(id)) return;
        const target = this.scrollTarget(id);
        if (!target) return;
        const unit =
          event.deltaMode === 1
            ? 16
            : event.deltaMode === 2
              ? this.report.elements[target].rect[3]
              : 1;
        this.scrollBy(target, event.deltaX * unit || 0, event.deltaY * unit || 0);
      },
      { passive: false },
    );
    return node;
  }
  // UI ancestry is authored explicitly, independently of the scene transform tree.
  scrollTarget(id) {
    if (this.scrollTargets.has(id)) return this.scrollTargets.get(id);
    const seen = new Set();
    let target = null;
    while (id && !seen.has(id)) {
      if (this.scrollTargets.has(id)) {
        target = this.scrollTargets.get(id);
        break;
      }
      seen.add(id);
      const element = this.report.elements[id];
      const layout = this.scene?.entities[id]?.components[LAYOUT];
      if (element?.scrollable || (layout?.overflow === 'scroll' && element)) {
        target = id;
        break;
      }
      id = layout?.parent;
    }
    for (const visited of seen) this.scrollTargets.set(visited, target);
    return target;
  }
  scrollBy(id, dx, dy) {
    const current = this.report.elements[id]?.scroll || [0, 0];
    this.scroll[id] = [clamp(current[0] + dx, -1e6, 1e6), clamp(current[1] + dy, -1e6, 1e6)];
    // Re-resolve immediately so subsequent events see Rust-clamped offsets.
    try {
      this.render(this.scene, this.simulation);
    } catch (error) {
      this.onError(error);
    }
  }
  pointerDown(id, event) {
    consume(event);
    if (!this.enabled || this.pointers.size >= 10 || this.pointers.has(event.pointerId)) return;
    const resolved = this.report.elements[id];
    if (resolved?.drag_source) {
      if (this.dragBlocked) return;
      if (event.button !== undefined && event.button !== 0) return;
      this.transitionDrag({
        kind: 'down',
        entity: id,
        pointer: `pointer:${event.pointerId}`,
        point: this.dragCoordinates(event),
      });
      if (this.dragState.source === id && this.dragState.pointer === `pointer:${event.pointerId}`) {
        this.suppressClick.add(id);
        this.pointers.set(event.pointerId, { entity: id, drag: true });
        this.focus(id);
        try {
          this.nodes.get(id)?.setPointerCapture?.(event.pointerId);
        } catch (error) {
          this.transitionDrag({ kind: 'cancel' });
          this.onError(error);
          return;
        }
        this.unlock();
      }
      return;
    }
    if (!resolved?.visible || !resolved.interactive || !this.eligible(id)) return;
    const control = this.scene.entities[id].components[CONTROL];
    if (event.button !== undefined && event.button !== 0) return;
    if (
      control?.kind === 'stick' &&
      [...this.pointers.values()].some((owner) => owner.entity === id)
    )
      return;
    if (control && !this.admitControl(id, control.kind === 'hold' ? event.pointerId : null)) return;
    this.suppressClick.delete(id);
    const owner = {
      entity: id,
      control: control?.kind,
      value: [0, 0],
      scroll: control ? null : this.scrollTarget(id),
      point: [event.clientX, event.clientY],
      moved: 0,
    };
    this.pointers.set(event.pointerId, owner);
    if (control?.kind === 'hold') {
      owner.value = [1, 0];
      this.pending.set(event.pointerId, { entity: id, value: [1, 0] });
    } else if (control?.kind === 'stick') this.stick(owner, event);
    this.focus(id);
    try {
      this.nodes.get(id)?.setPointerCapture?.(event.pointerId);
    } catch (error) {
      this.pointers.delete(event.pointerId);
      this.pending.delete(event.pointerId);
      this.resetStick(id);
      this.onError(error);
      return;
    }
    this.unlock();
  }
  stick(owner, event) {
    const rect = this.report.elements[owner.entity]?.rect;
    const layer = this.layer.getBoundingClientRect?.() || { left: 0, top: 0 };
    if (!rect) return;
    const [x, y, w, h] = rect;
    owner.value = [
      clamp((event.clientX - layer.left - x - w / 2) / (w / 2), -1, 1),
      clamp(-(event.clientY - layer.top - y - h / 2) / (h / 2), -1, 1),
    ];
    // Only device normalization here; radial deadzone and action mapping are Rust.
    if (!owner.value.every(Number.isFinite)) owner.value = [0, 0];
    const node = this.nodes.get(owner.entity);
    if (node) {
      this.write(node, 'style', '--stick-x', String(owner.value[0]));
      this.write(node, 'style', '--stick-y', String(-owner.value[1]));
    }
  }
  pointerMove(event) {
    consume(event);
    const owner = this.pointers.get(event.pointerId);
    if (!owner || !this.enabled) return;
    if (owner.drag) {
      this.dragPoint = {
        kind: 'move',
        pointer: `pointer:${event.pointerId}`,
        point: this.dragCoordinates(event),
      };
    } else if (owner.control === 'stick') this.stick(owner, event);
    else if (owner.scroll) {
      const dx = owner.point[0] - event.clientX,
        dy = owner.point[1] - event.clientY;
      owner.point = [event.clientX, event.clientY];
      owner.moved += Math.abs(dx) + Math.abs(dy);
      if (owner.moved > 6) {
        this.suppressClick.add(owner.entity);
        this.scrollBy(owner.scroll, dx, dy);
      }
    }
  }
  pointerEnd(event, canceled) {
    consume(event);
    const owner = this.pointers.get(event.pointerId);
    if (!owner) return;
    if (owner.drag) {
      this.flushDragPoint();
      if (this.dragState.source)
        this.transitionDrag(
          canceled
            ? { kind: 'cancel' }
            : {
                kind: 'up',
                pointer: `pointer:${event.pointerId}`,
                point: this.dragCoordinates(event),
              },
        );
    }
    this.pointers.delete(event.pointerId);
    if (canceled) this.pending.delete(event.pointerId);
    const node = this.nodes.get(owner.entity);
    this.resetStick(owner.entity);
    try {
      node?.releasePointerCapture?.(event.pointerId);
    } catch {}
  }
  resetStick(id) {
    const node = this.nodes.get(id);
    if (node) {
      this.write(node, 'style', '--stick-x', '0');
      this.write(node, 'style', '--stick-y', '0');
    }
  }
  cancelEntity(id, preserveScroll = false) {
    if (this.hovered === id) this.hovered = null;
    if (this.dragState.source === id) this.transitionDrag({ kind: 'cancel' });
    this.widgets.cancel(id);
    for (const [pointer, owner] of this.pointers)
      if (owner.entity === id) {
        if (preserveScroll && owner.scroll && this.report.elements[owner.scroll]?.visible) continue;
        this.pointers.delete(pointer);
        this.pending.delete(pointer);
        this.resetStick(id);
        try {
          this.nodes.get(id)?.releasePointerCapture?.(pointer);
        } catch {}
      }
    for (const [pointer, owner] of this.pending)
      if (owner.entity === id) this.pending.delete(pointer);
    for (const [key, owner] of this.keyHolds) if (owner.entity === id) this.keyHolds.delete(key);
    // Keep the shared prior observation until reconcile can restore a closing
    // scope. Clearing it here would erase history when the old node is removed.
    if (this.focused === id) this.focus(null, true, Boolean(this.report.routing));
  }
  admitControl(id, pendingKey = null) {
    const active = new Set(
      [...this.pointers.values(), ...this.keyHolds.values(), ...this.pending.values()]
        .filter((owner) => this.scene?.entities[owner.entity]?.components[CONTROL])
        .map((owner) => owner.entity),
    );
    const pendingRoom =
      pendingKey === null || this.pending.has(pendingKey) || this.pending.size < 10;
    if ((active.has(id) || active.size < 10) && pendingRoom) return true;
    this.rejectedControls = Math.min(Number.MAX_SAFE_INTEGER, this.rejectedControls + 1);
    return false;
  }
  controls() {
    const values = new Map();
    // Multiple fingers on one hold retain that control until the last release.
    // For a stick the first captured pointer owns the value until it releases.
    for (const owner of [
      ...this.pointers.values(),
      ...this.keyHolds.values(),
      ...this.pending.values(),
    ]) {
      if (!this.scene?.entities[owner.entity]?.components[CONTROL]) continue;
      if (!values.has(owner.entity))
        values.set(owner.entity, { entity: owner.entity, value: [...owner.value] });
    }
    this.pending.clear();
    return { controls: [...values.values()] };
  }
  leaveFocus() {
    if (this.modalActive()) return;
    this.focus(null);
    this.navigationScroll = null;
    for (const key of this.keyHolds.keys()) this.pending.delete(key);
    this.keyHolds.clear();
  }
  focus(id, moveDom = true, resolved = false, skipPopup = false) {
    if (this.report.routing && !resolved) {
      this.transitionFocus(id ? { kind: 'set', value: id } : { kind: 'clear' });
      return;
    }
    if (id && !this.focusIds.has(id)) return;
    const previous = this.focused;
    this.focused = id;
    if (!this.rendering && !skipPopup) this.transitionPopup();
    if (id) this.navigationScroll = this.scrollTarget(id);
    if (previous) {
      const node = this.nodes.get(previous);
      if (node && previous !== id) this.write(node, 'dataset', 'focused', 'false');
    }
    const node = this.nodes.get(id);
    if (node) {
      this.write(node, 'dataset', 'focused', 'true');
      if (moveDom && document.activeElement !== node) node.focus?.({ preventScroll: true });
    } else if (moveDom && this.nodes.get(previous) === document.activeElement)
      this.nodes.get(previous)?.blur?.();
  }
  navigate(direction) {
    if (this.report.routing) {
      const vector = { left: [-1, 0], right: [1, 0], up: [0, -1], down: [0, 1] }[direction];
      return this.transitionFocus(
        vector ? { kind: 'direction', value: vector } : { kind: direction },
      );
    }
    const order = this.report.focus_order;
    if (!order.length) return false;
    let next = order[0];
    if (this.focused) {
      if (direction === 'next' || direction === 'previous') {
        next =
          order[
            (order.indexOf(this.focused) + (direction === 'next' ? 1 : order.length - 1)) %
              order.length
          ];
      } else {
        const current = this.report.elements[this.focused].rect;
        const axis = direction === 'left' || direction === 'right' ? 0 : 1;
        const sign = direction === 'left' || direction === 'up' ? -1 : 1;
        let best = Infinity;
        next = this.focused;
        for (const id of order) {
          const rect = this.report.elements[id].rect;
          const dx = rect[0] + rect[2] / 2 - current[0] - current[2] / 2;
          const dy = rect[1] + rect[3] / 2 - current[1] - current[3] / 2;
          const primary = [dx, dy][axis] * sign;
          const cross = Math.abs([dy, dx][axis]);
          if (primary > 0 && primary + cross * 2 < best) {
            best = primary + cross * 2;
            next = id;
          }
        }
      }
    }
    this.focus(next);
    return true;
  }
  activate(id) {
    if (!this.enabled || !this.report.elements[id]?.interactive) return;
    const ui = this.scene.entities[id]?.components[UI];
    if (ui?.action) this.pulse(ui.action);
    this.unlock();
  }
  press(key) {
    if (!this.focused) return;
    const control = this.scene.entities[this.focused]?.components[CONTROL];
    if (control?.kind === 'hold') {
      if (!this.admitControl(this.focused, key)) return;
      const owner = { entity: this.focused, value: [1, 0] };
      this.keyHolds.set(key, owner);
      this.pending.set(key, owner);
    } else if (!control) this.activate(this.focused);
  }
  capturesKey(code) {
    return (
      this.enabled &&
      (this.modalActive() ||
        (code === 'Tab'
          ? this.report.focus_order.length > 0
          : (this.focused || this.navigationScroll) &&
            [
              'ArrowLeft',
              'ArrowRight',
              'ArrowUp',
              'ArrowDown',
              'Space',
              'Enter',
              'Escape',
              'PageUp',
              'PageDown',
              'Home',
              'End',
            ].includes(code)))
    );
  }
  keyDown(event) {
    if (!this.enabled) return false;
    if (this.modalActive() && event.code === 'Escape') {
      consume(event);
      return true;
    }
    if (event.code === 'Escape' && (this.focused || this.navigationScroll)) {
      this.leaveFocus();
      consume(event);
      return true;
    }
    if (['PageUp', 'PageDown', 'Home', 'End'].includes(event.code)) {
      const target = this.focused ? this.scrollTarget(this.focused) : this.navigationScroll;
      const resolved = this.report.elements[target];
      if (!target || !resolved?.visible) return false;
      const delta =
        event.code === 'Home'
          ? -1e6
          : event.code === 'End'
            ? 1e6
            : resolved.rect[3] * (event.code === 'PageUp' ? -1 : 1);
      this.scrollBy(target, 0, delta);
      if (!this.focused)
        this.focus(this.report.focus_order.find((id) => this.scrollTarget(id) === target) || null);
      consume(event);
      return true;
    }
    if (
      this.focused &&
      !['Tab', 'Escape'].includes(event.code) &&
      this.widgets.collectionKey(this.focused, event.code, event.repeat)
    ) {
      consume(event);
      return true;
    }
    if (!this.report.focus_order.length) return false;
    if (event.code === 'Tab') {
      this.navigate(event.shiftKey ? 'previous' : 'next');
      consume(event);
      return true;
    }
    if (!this.focused) return false;
    const direction = { ArrowLeft: 'left', ArrowRight: 'right', ArrowUp: 'up', ArrowDown: 'down' }[
      event.code
    ];
    if (direction) this.navigate(direction);
    else if (event.code === 'Enter' || event.code === 'Space') {
      if (!event.repeat) this.press(event.code);
    } else if (event.code === 'Escape') {
      this.leaveFocus();
    } else return false;
    consume(event);
    return true;
  }
  keyUp(event) {
    const held = this.keyHolds.delete(event.code);
    if (held || (this.focused && ['Enter', 'Space'].includes(event.code))) {
      consume(event);
      return true;
    }
    return false;
  }
  gamepads(pads, now = performance.now(), unbound = () => true) {
    if (!this.enabled || (!this.report.focus_order.length && !this.navigationScroll)) return;
    const present = new Set();
    pads.forEach((pad, index) => {
      // View/Select enters/leaves UI navigation only when not authored as a game
      // binding. Dpad/A keep their normal gameplay meaning outside UI focus.
      const toggle = `pad:${index}:8`;
      present.add(toggle);
      if (pad.buttons[8] > 0.5 && unbound(index, 8)) {
        if (!this.padNavigation.has(toggle)) {
          if (this.focused || this.navigationScroll) this.leaveFocus();
          else this.navigate('next');
          this.padNavigation.set(toggle, { next: Infinity });
        }
        pad.buttons[8] = 0;
      } else this.padNavigation.delete(toggle);
      for (const [button, direction] of [
        [12, 'up'],
        [13, 'down'],
        [14, 'left'],
        [15, 'right'],
        [0, 'activate'],
      ]) {
        const key = `pad:${index}:${button}`;
        present.add(key);
        const down = pad.buttons[button] > 0.5;
        const previous = this.padNavigation.get(key);
        if (down && this.focused) {
          if (!previous || (direction !== 'activate' && now >= previous.next)) {
            if (direction === 'activate') this.press(key);
            else this.navigate(direction);
            this.padNavigation.set(key, { next: now + (previous ? 120 : 400) });
          }
          // Consumed navigation must not also become a gameplay button.
          pad.buttons[button] = 0;
        } else {
          this.padNavigation.delete(key);
          this.keyHolds.delete(key);
        }
      }
    });
    for (const key of this.padNavigation.keys())
      if (!present.has(key)) {
        this.padNavigation.delete(key);
        this.keyHolds.delete(key);
        this.pending.delete(key);
      }
  }
}
