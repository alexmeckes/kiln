// Presentation & guarded-edit helper for authored UI bounds and anchors in Studio.
// Layout math mirrors crates/engine_features/src/ui.rs; persistence stays in guarded scene commits.
export const UI_COMPONENT = 'engine.ui@1';
export const UI_NODE_COMPONENT = 'engine.ui_node@1';

export const UI_ANCHORS = Object.freeze([
  'top_left',
  'top_center',
  'top_right',
  'center_left',
  'center',
  'center_right',
  'bottom_left',
  'bottom_center',
  'bottom_right',
]);

export const UI_OVERLAY_LIMITS = Object.freeze({
  nodes: 128,
  minOffset: -16384,
  maxOffset: 16384,
  minSize: 1,
  maxSize: 8192,
});

const KIND_COLORS = Object.freeze({
  panel: '#57e1f5',
  button: '#ffce73',
  text: '#87eda0',
  selected: '#f472b6',
});

function clamp(value, min, max) {
  return Math.max(min, Math.min(max, value));
}

function roundOffset(value) {
  return Math.round(value * 100) / 100;
}

/** Return the authored UI component entry (`engine.ui@1` or `engine.ui_node@1`) on an entity. */
export function getUiComponentEntry(entity) {
  const components = entity?.components;
  if (!components || typeof components !== 'object') return null;
  if (components[UI_COMPONENT] && typeof components[UI_COMPONENT] === 'object') {
    return { component: UI_COMPONENT, value: components[UI_COMPONENT] };
  }
  if (components[UI_NODE_COMPONENT] && typeof components[UI_NODE_COMPONENT] === 'object') {
    return { component: UI_NODE_COMPONENT, value: components[UI_NODE_COMPONENT] };
  }
  return null;
}

/** Normalize an authored UI anchor name to one of the 9 supported engine anchor variants. */
export function normalizeUiAnchor(anchor) {
  return UI_ANCHORS.includes(anchor) ? anchor : 'top_left';
}

/**
 * Resolve an authored UI rect `[x, y, width, height]` + `anchor` + `fit_viewport` into
 * viewport pixel coordinates and its visual anchor reference point.
 * Matches `crates/engine_features/src/ui.rs` (`resolve_rect`).
 */
export function resolveUiRect(element, viewport) {
  const vw = Math.max(1, Number(viewport?.[0]) || 1);
  const vh = Math.max(1, Number(viewport?.[1]) || 1);
  const rawRect = Array.isArray(element?.rect) && element.rect.length === 4 ? element.rect : null;
  const x0 = rawRect && Number.isFinite(Number(rawRect[0])) ? Number(rawRect[0]) : 0;
  const y0 = rawRect && Number.isFinite(Number(rawRect[1])) ? Number(rawRect[1]) : 0;
  let w = rawRect && Number.isFinite(Number(rawRect[2])) ? Number(rawRect[2]) : 160;
  let h = rawRect && Number.isFinite(Number(rawRect[3])) ? Number(rawRect[3]) : 32;
  w = Math.max(UI_OVERLAY_LIMITS.minSize, w);
  h = Math.max(UI_OVERLAY_LIMITS.minSize, h);
  const anchor = normalizeUiAnchor(element?.anchor);
  const fitViewport = Boolean(element?.fit_viewport);

  if (fitViewport) {
    const marginX =
      anchor === 'top_center' || anchor === 'bottom_center' || anchor === 'center'
        ? 0
        : 2 * Math.max(0, x0);
    const marginY =
      anchor === 'center_left' || anchor === 'center_right' || anchor === 'center'
        ? 0
        : 2 * Math.max(0, y0);
    w = Math.min(w, Math.min(vw, Math.max(1, vw - marginX)));
    h = Math.min(h, Math.min(vh, Math.max(1, vh - marginY)));
  }

  let left = x0;
  let top = y0;
  let anchorPoint = [0, 0];
  switch (anchor) {
    case 'top_left':
      left = x0;
      top = y0;
      anchorPoint = [0, 0];
      break;
    case 'top_center':
      left = (vw - w) / 2 + x0;
      top = y0;
      anchorPoint = [vw / 2, 0];
      break;
    case 'top_right':
      left = vw - w - x0;
      top = y0;
      anchorPoint = [vw, 0];
      break;
    case 'center_left':
      left = x0;
      top = (vh - h) / 2 + y0;
      anchorPoint = [0, vh / 2];
      break;
    case 'center':
      left = (vw - w) / 2 + x0;
      top = (vh - h) / 2 + y0;
      anchorPoint = [vw / 2, vh / 2];
      break;
    case 'center_right':
      left = vw - w - x0;
      top = (vh - h) / 2 + y0;
      anchorPoint = [vw, vh / 2];
      break;
    case 'bottom_left':
      left = x0;
      top = vh - h - y0;
      anchorPoint = [0, vh];
      break;
    case 'bottom_center':
      left = (vw - w) / 2 + x0;
      top = vh - h - y0;
      anchorPoint = [vw / 2, vh];
      break;
    case 'bottom_right':
      left = vw - w - x0;
      top = vh - h - y0;
      anchorPoint = [vw, vh];
      break;
  }

  if (fitViewport) {
    left = clamp(left, 0, Math.max(0, vw - w));
    top = clamp(top, 0, Math.max(0, vh - h));
  }

  return { left, top, width: w, height: h, anchor, anchorPoint };
}

/**
 * Convert a screen-space pointer/keyboard delta `(dx, dy)` into the authored `rect[0..2]`
 * delta for a given `anchor` so moving visually right/down always matches the user's intent.
 */
export function screenDeltaToAuthoredDelta(anchor, dx, dy) {
  const normalized = normalizeUiAnchor(anchor);
  const safeDx = Number.isFinite(Number(dx)) ? Number(dx) : 0;
  const safeDy = Number.isFinite(Number(dy)) ? Number(dy) : 0;
  const invertX =
    normalized === 'top_right' || normalized === 'center_right' || normalized === 'bottom_right';
  const invertY =
    normalized === 'bottom_left' || normalized === 'bottom_center' || normalized === 'bottom_right';
  return [invertX ? -safeDx : safeDx, invertY ? -safeDy : safeDy];
}

/** Collect bounded, z-ordered overlay descriptors for every authored UI entity in `scene`. */
export function collectUiOverlayBoxes(scene, viewport) {
  const entities = scene?.entities;
  if (!entities || typeof entities !== 'object') {
    return { boxes: [], truncated: false };
  }
  const all = [];
  for (const [entityId, entity] of Object.entries(entities)) {
    const entry = getUiComponentEntry(entity);
    if (!entry) continue;
    const value = entry.value;
    const authoredRect =
      Array.isArray(value.rect) && value.rect.length === 4
        ? value.rect.map((n) => (Number.isFinite(Number(n)) ? Number(n) : 0))
        : [0, 0, 160, 32];
    const resolved = resolveUiRect(value, viewport);
    const zIndex = Number.isInteger(value.z_index) ? value.z_index : 0;
    all.push({
      entityId,
      label: String(entity.label || entityId).slice(0, 64),
      component: entry.component,
      kind: typeof value.kind === 'string' ? value.kind : 'text',
      anchor: resolved.anchor,
      visible: value.visible !== false,
      zIndex,
      authoredRect,
      screenRect: [resolved.left, resolved.top, resolved.width, resolved.height],
      anchorPoint: resolved.anchorPoint,
    });
  }
  all.sort((a, b) => a.zIndex - b.zIndex || a.entityId.localeCompare(b.entityId));
  const truncated = all.length > UI_OVERLAY_LIMITS.nodes;
  return {
    boxes: truncated ? all.slice(0, UI_OVERLAY_LIMITS.nodes) : all,
    truncated,
  };
}

/** Return the top-most UI box containing screen point `[px, py]`, or `null`. */
export function hitTestUiBoxes(boxes, point, { includeHidden = false } = {}) {
  if (!Array.isArray(boxes) || !Array.isArray(point) || point.length !== 2) return null;
  const [px, py] = point;
  if (!Number.isFinite(px) || !Number.isFinite(py)) return null;
  for (let index = boxes.length - 1; index >= 0; index--) {
    const box = boxes[index];
    if (!includeHidden && !box.visible) continue;
    const [left, top, width, height] = box.screenRect;
    if (px >= left && px <= left + width && py >= top && py <= top + height) {
      return box;
    }
  }
  return null;
}

/**
 * Build a guarded `component.set` operation nudging an entity's UI `rect` offset by `(dx, dy)`.
 * Returns `null` when the delta produces no change; throws if the target entity lacks a UI rect.
 */
export function buildUiNudgeOperation(
  scene,
  entityId,
  dx,
  dy,
  { space = 'screen', round = true } = {},
) {
  const entity = scene?.entities?.[entityId];
  const entry = getUiComponentEntry(entity);
  if (!entry) {
    throw new Error(`Entity "${entityId}" does not have ${UI_COMPONENT} or ${UI_NODE_COMPONENT}.`);
  }
  const currentRect =
    Array.isArray(entry.value.rect) && entry.value.rect.length === 4
      ? entry.value.rect.map((n) => Number(n))
      : [0, 0, 160, 32];
  if (currentRect.some((n) => !Number.isFinite(n))) {
    throw new Error(`Entity "${entityId}" has a non-finite UI rect.`);
  }
  const [rawAdx, rawAdy] =
    space === 'authored'
      ? [Number(dx) || 0, Number(dy) || 0]
      : screenDeltaToAuthoredDelta(entry.value.anchor, dx, dy);
  const adx = round ? Math.round(rawAdx) : roundOffset(rawAdx);
  const ady = round ? Math.round(rawAdy) : roundOffset(rawAdy);
  const nextX = clamp(
    round ? Math.round(currentRect[0] + adx) : roundOffset(currentRect[0] + adx),
    UI_OVERLAY_LIMITS.minOffset,
    UI_OVERLAY_LIMITS.maxOffset,
  );
  const nextY = clamp(
    round ? Math.round(currentRect[1] + ady) : roundOffset(currentRect[1] + ady),
    UI_OVERLAY_LIMITS.minOffset,
    UI_OVERLAY_LIMITS.maxOffset,
  );
  if (nextX === currentRect[0] && nextY === currentRect[1]) {
    return null;
  }
  const nextRect = [nextX, nextY, currentRect[2], currentRect[3]];
  const expected = Object.hasOwn(entry.value, 'rect') ? structuredClone(entry.value.rect) : null;
  return {
    component: entry.component,
    delta: [nextX - currentRect[0], nextY - currentRect[1]],
    nextRect,
    operation: {
      op: 'component.set',
      entity_id: entityId,
      component: entry.component,
      pointer: '/rect',
      expected,
      value: nextRect,
    },
  };
}

export class UiBoundsOverlay {
  constructor(canvas, status = null) {
    this.canvas = canvas;
    this.context = canvas?.getContext?.('2d') || null;
    this.status = status;
    this.enabled = false;
    this.dragPreview = null;
    this.last = { enabled: false, count: 0, selected: '', truncated: false, boxes: [] };
    this.clear();
  }

  setEnabled(enabled) {
    this.enabled = Boolean(enabled);
    if (!this.enabled) this.dragPreview = null;
    this.clear();
    return this.enabled;
  }

  setDragPreview(preview) {
    this.dragPreview = preview ? { ...preview } : null;
  }

  clear() {
    if (this.context && this.canvas) {
      this.context.setTransform(1, 0, 0, 1, 0, 0);
      this.context.clearRect(0, 0, this.canvas.width, this.canvas.height);
    }
    if (this.canvas) this.canvas.hidden = !this.enabled;
    if (this.status) {
      this.status.hidden = !this.enabled;
      this.status.textContent = this.enabled ? 'UI bounds: no authored UI elements' : '';
    }
    this.last = { enabled: this.enabled, count: 0, selected: '', truncated: false, boxes: [] };
  }

  hitTest(px, py) {
    if (!this.enabled) return null;
    return hitTestUiBoxes(this.last.boxes, [px, py]);
  }

  observation() {
    return structuredClone(this.last);
  }

  render(scene, selectedId = '') {
    if (!this.enabled) {
      this.clear();
      return this.observation();
    }
    if (!this.canvas || !this.context) return this.observation();
    const width = Math.max(1, this.canvas.clientWidth || this.canvas.width || 1);
    const height = Math.max(1, this.canvas.clientHeight || this.canvas.height || 1);
    const ratio = Math.min(globalThis.devicePixelRatio || 1, 2);
    this.canvas.hidden = false;
    this.canvas.width = Math.min(4096, Math.ceil(width * ratio));
    this.canvas.height = Math.min(4096, Math.ceil(height * ratio));
    const ctx = this.context;
    ctx.setTransform(this.canvas.width / width, 0, 0, this.canvas.height / height, 0, 0);
    ctx.clearRect(0, 0, width, height);

    const { boxes, truncated } = collectUiOverlayBoxes(scene, [width, height]);
    this.last = {
      enabled: true,
      count: boxes.length,
      selected: selectedId || '',
      truncated,
      boxes,
    };

    for (const box of boxes) {
      const selected = box.entityId === selectedId;
      const draggingThis =
        this.dragPreview && this.dragPreview.entityId === box.entityId ? this.dragPreview : null;
      const [baseLeft, baseTop, rectW, rectH] = box.screenRect;
      const left = baseLeft + (draggingThis?.dx || 0);
      const top = baseTop + (draggingThis?.dy || 0);
      const color = selected ? KIND_COLORS.selected : KIND_COLORS[box.kind] || KIND_COLORS.text;

      ctx.save();
      if (!box.visible) ctx.setLineDash([4, 4]);
      ctx.strokeStyle = color;
      ctx.lineWidth = selected ? 2.5 : 1.5;
      ctx.fillStyle = selected ? 'rgba(244, 114, 182, 0.14)' : 'rgba(87, 225, 245, 0.06)';
      ctx.fillRect(left, top, rectW, rectH);
      ctx.strokeRect(left + 0.5, top + 0.5, Math.max(1, rectW - 1), Math.max(1, rectH - 1));

      // Anchor guide line & diamond pin for selected box (or small dot for unselected).
      const [ax, ay] = box.anchorPoint;
      const clampedAx = clamp(ax, 5, Math.max(5, width - 5));
      const clampedAy = clamp(ay, 5, Math.max(5, height - 5));
      if (selected) {
        ctx.setLineDash([3, 3]);
        ctx.strokeStyle = 'rgba(244, 114, 182, 0.75)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(clampedAx, clampedAy);
        ctx.lineTo(left + rectW / 2, top + rectH / 2);
        ctx.stroke();
        ctx.setLineDash([]);
      }
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.arc(clampedAx, clampedAy, selected ? 4.5 : 3, 0, Math.PI * 2);
      ctx.fill();

      // Compact badge with label, anchor and pixel dimensions.
      const badgeText = `${box.label} [${box.anchor} · ${Math.round(rectW)}×${Math.round(rectH)}]`;
      ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
      const badgeW = Math.min(260, ctx.measureText(badgeText).width + 10);
      const badgeH = 16;
      const badgeX = clamp(left, 2, Math.max(2, width - badgeW - 2));
      const badgeY = top >= badgeH + 3 ? top - badgeH - 2 : Math.min(height - badgeH - 2, top + 2);
      ctx.fillStyle = 'rgba(13, 19, 28, 0.88)';
      ctx.fillRect(badgeX, badgeY, badgeW, badgeH);
      ctx.fillStyle = color;
      ctx.fillText(badgeText, badgeX + 5, badgeY + 11);
      ctx.restore();
    }

    if (this.status) {
      this.status.hidden = false;
      const selectedBox = boxes.find((entry) => entry.entityId === selectedId);
      if (selectedBox) {
        const dragNote =
          this.dragPreview && this.dragPreview.entityId === selectedBox.entityId
            ? ` · drag (${Math.round(this.dragPreview.dx)}, ${Math.round(this.dragPreview.dy)})`
            : '';
        this.status.textContent =
          `UI bounds · ${boxes.length} node(s) · selected "${selectedBox.label}" ` +
          `(${selectedBox.anchor}, rect [${selectedBox.authoredRect.join(', ')}])${dragNote} · drag or Arrow keys to nudge`;
      } else {
        this.status.textContent =
          boxes.length > 0
            ? `UI bounds · ${boxes.length} node(s)${truncated ? ' (truncated)' : ''} · click box to select, drag or Arrow keys to nudge`
            : 'UI bounds · no authored UI elements in scene';
      }
    }
    return this.observation();
  }
}
