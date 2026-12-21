// Shared Studio constants, pure helpers, component defaults, and core UI/API helpers.
export const $ = (id) => document.getElementById(id);
export const TRANSFORM = 'engine.transform3d@1';
export const SHAPE = 'engine.shape@1';
export const clone = (value) => structuredClone(value);
export const pretty = (value) => JSON.stringify(value, null, 2);
export const human = (value) => value.replace(/_/g, ' ').replace(/^./, (s) => s.toUpperCase());
export const componentName = (key) =>
  human(key.split('.').at(-1).replace(/@.*/, '').replace('3d', ' 3D'));
export const symbol = (entity) =>
  entity?.components['engine.mesh@1']
    ? '⬡'
    : entity?.components[SHAPE]?.kind === 'sphere'
      ? '●'
      : entity?.components[SHAPE]
        ? '▧'
        : '⌖';
export const node = (tag, className, text) => {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text !== undefined) el.textContent = text;
  return el;
};

export const linearToSrgb = (value) =>
  value <= 0.0031308 ? value * 12.92 : 1.055 * value ** (1 / 2.4) - 0.055;
export const srgbToLinear = (value) =>
  value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;

// Schema-driven authoring: built-in defaults and custom component JSON.
export const defaults = {
  'engine.transform3d@1': { translation: [0, 0.5, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
  'engine.shape@1': { kind: 'box', color: [0.38, 0.57, 0.86] },
  'engine.body@1': { kind: 'static', solid: true },
  'engine.material@1': { color: [0.65, 0.72, 0.84], roughness: 0.65, metallic: 0.1 },
  'engine.rigid_body@1': {
    kind: 'dynamic',
    mass: 1,
    restitution: 0.3,
    friction: 0.6,
    velocity: [0, 0, 0],
    gravity_scale: 1,
  },
  'engine.collider@1': { shape: 'box', sensor: false },
  'game.player@1': { speed: 6, dash_speed: 25, dash_ticks: 12, cooldown_ticks: 300, health: 100 },
  'game.enemy@1': { speed: 2, damage: 10 },
  'game.pickup@1': { amount: 1, respawn_ticks: 0 },
  'engine.ui@1': {
    kind: 'text',
    text: 'Hello world',
    rect: [20, 20, 260, 36],
    anchor: 'top_left',
    color: [1, 1, 1, 1],
    background: [0.05, 0.07, 0.1, 0.8],
    font_size: 18,
    visible: true,
    z_index: 0,
    action: null,
    binding: null,
  },
  'engine.animation@1': {
    duration_ticks: 120,
    looped: true,
    autoplay: true,
    tracks: [
      {
        property: 'translation',
        keys: [
          { tick: 0, value: [0, 0.5, 0] },
          { tick: 60, value: [0, 2, 0] },
          { tick: 120, value: [0, 0.5, 0] },
        ],
      },
    ],
    markers: [],
  },
  'engine.input_map@1': { bindings: [] },
};
export function componentDefault(type) {
  if (defaults[type]) return clone(defaults[type]);
  const descriptor = state.schema.components?.[type];
  if (descriptor?.default !== undefined) return clone(descriptor.default);
  const value = {};
  for (const [key, field] of Object.entries(descriptor?.fields || {}))
    if (field.default !== undefined) value[key] = clone(field.default);
  return value;
}

export function quaternionToEuler(q) {
  const [x, y, z, w] = q;
  return [
    Math.atan2(2 * (w * x + y * z), 1 - 2 * (x * x + y * y)),
    Math.asin(Math.max(-1, Math.min(1, 2 * (w * y - z * x)))),
    Math.atan2(2 * (w * z + x * y), 1 - 2 * (y * y + z * z)),
  ].map((v) => (v * 180) / Math.PI);
}
export function eulerToQuaternion(e) {
  const [x, y, z] = e.map((v) => (v * Math.PI) / 360),
    cx = Math.cos(x),
    sx = Math.sin(x),
    cy = Math.cos(y),
    sy = Math.sin(y),
    cz = Math.cos(z),
    sz = Math.sin(z);
  return [
    sx * cy * cz - cx * sy * sz,
    cx * sy * cz + sx * cy * sz,
    cx * cy * sz - sx * sy * cz,
    cx * cy * cz + sx * sy * sz,
  ];
}

export function download(name, bytes, type) {
  const url = URL.createObjectURL(new Blob([bytes], { type }));
  const anchor = node('a');
  anchor.href = url;
  anchor.download = name;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function createStudioCore(deps) {
  const { state } = deps;
  let toastTimer;
  const live = () => (state.playing ? state.game : state.editor);
  function record(kind, message, tick = state.snapshot?.tick ?? 0) {
    state.events.unshift({ kind, message: String(message), tick });
    state.events = state.events.slice(0, 160);
    $('event-count').textContent = state.events.length;
    const fragment = document.createDocumentFragment();
    for (const event of state.events.slice(0, 80)) {
      const row = node('div', `event-entry ${event.kind === 'error' ? 'error' : ''}`);
      row.append(
        node('time', '', `T ${event.tick}`),
        node('strong', '', event.kind),
        node('span', '', event.message),
      );
      fragment.append(row);
    }
    $('event-list').replaceChildren(fragment);
  }
  function notify(message, error = false) {
    $('toast').textContent = String(message);
    $('toast').classList.toggle('error', error);
    $('toast').hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(
      () => {
        $('toast').hidden = true;
      },
      error ? 8000 : 3500,
    );
  }
  function fail(error) {
    const message = error?.message || String(error);
    record('error', message);
    notify(message, true);
    return message;
  }
  async function api(path, data) {
    const response = await fetch(
      path,
      data === undefined
        ? { cache: 'no-store' }
        : {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(data),
          },
    );
    let envelope;
    try {
      envelope = await response.json();
    } catch {
      throw new Error(`Project service returned HTTP ${response.status} without a JSON response.`);
    }
    if (!response.ok || !envelope.ok) {
      const error = new Error(
        `${envelope.error?.code || response.status}: ${envelope.error?.message || response.statusText}`,
      );
      error.details = envelope.error?.details;
      error.code = envelope.error?.code;
      throw error;
    }
    return envelope.result;
  }
  function busy(next, message = '') {
    state.busy = next;
    $('operation-status').textContent = message;
  }
  function savedStatus() {
    $('save-status').textContent = state.pending
      ? 'Transaction pending · Refresh to reconcile'
      : state.connected
        ? 'Saved to project'
        : 'Local preview · download to save';
    $('save-dot').classList.toggle('dirty', !state.connected && state.dirty);
    $('document-revision').textContent = state.revision ? state.revision.slice(0, 10) : 'IN MEMORY';
    $('undo-button').disabled = !state.undo.length || state.busy || state.playing;
    $('redo-button').disabled = !state.redo.length || state.busy || state.playing;
  }
  function ensureEditable() {
    if (state.playing) throw new Error('Stop the running game before changing the authored scene.');
    if (state.rendererRecovering) throw new Error('Wait for GPU recovery to finish.');
    if (state.busy) throw new Error('An operation is already in progress.');
    if (state.pending)
      throw new Error('Refresh to reconcile the pending transaction before another edit.');
  }
  function scenePath(path) {
    return `/api/scene?path=${encodeURIComponent(path)}&include_runtime=false`;
  }

  function mountErrorListeners() {
    window.addEventListener('error', (event) => fail(event.error || event.message));
    window.addEventListener('unhandledrejection', (event) => fail(event.reason));
  }
  return {
    live,
    record,
    notify,
    fail,
    api,
    busy,
    savedStatus,
    ensureEditable,
    scenePath,
    mountErrorListeners,
  };
}
