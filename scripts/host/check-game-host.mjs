// Real host module against device/DOM mocks; GPU and IndexedDB need browser acceptance.
import assert from 'node:assert/strict';
import { GameHost, cameraListener, wavDecodedBytes, wheelPixels } from '../../web/game-host.js';
class Surface {
  constructor(tag = 'DIV') {
    this.tagName = tag;
    this.listeners = {};
    this.style = {};
    this.dataset = {};
    this.children = [];
  }
  addEventListener(type, callback) {
    (this.listeners[type] ||= []).push(callback);
  }
  emit(type, data = {}) {
    for (const fn of this.listeners[type] || []) fn({ target: this, preventDefault() {}, ...data });
  }
  append(node) {
    this.children.push(node);
  }
  remove() {
    this.removed = true;
  }
}
const param = () => ({
  value: 0,
  setValueAtTime(v) {
    this.value = v;
  },
});
class Audio {
  constructor() {
    this.state = 'suspended';
    this.currentTime = 0;
    this.destination = {};
    this.starts = [];
    this.stops = 0;
    this.resumes = 0;
    this.listener = Object.fromEntries(
      ['position', 'forward', 'up'].flatMap((n) => ['X', 'Y', 'Z'].map((a) => [n + a, param()])),
    );
  }
  async resume() {
    this.state = 'running';
    this.resumes++;
  }
  createGain() {
    return { gain: param(), connect() {}, disconnect() {} };
  }
  createBufferSource() {
    const ctx = this;
    return {
      connect() {},
      disconnect() {},
      start(_, offset) {
        ctx.starts.push(offset);
      },
      stop() {
        ctx.stops++;
      },
    };
  }
  createPanner() {
    return {
      ...Object.fromEntries(['X', 'Y', 'Z'].map((a) => ['position' + a, param()])),
      connect() {},
      disconnect() {},
    };
  }
}
globalThis.window = new Surface();
window.AudioContext = Audio;
globalThis.document = new Surface();
document.createElement = (tag) => new Surface(tag.toUpperCase());
Object.defineProperty(globalThis, 'navigator', {
  value: { getGamepads: () => [] },
  configurable: true,
});
const canvas = new Surface('CANVAS'),
  layer = new Surface(),
  errors = [];
const host = new GameHost(canvas, layer, { onError: (e) => errors.push(e.message) });
const scene = {
  entities: {
    input: {
      components: {
        'engine.input_map@1': {
          bindings: [{ kind: 'keyboard', code: 'KeyE', action: 'interact', value: 1 }],
        },
      },
    },
  },
};
host.configure(scene);
host.enabled = true;
window.emit('keydown', { code: 'KeyE', repeat: false });
await Promise.resolve();
assert.equal(host.audioContext.state, 'running', 'Keyboard-only players must unlock audio');
assert(host.keys.has('KeyE'));
const resumes = host.audioContext.resumes;
window.emit('keydown', { code: 'KeyQ', target: { tagName: 'INPUT' } });
assert(!host.keys.has('KeyQ'));
assert.equal(host.audioContext.resumes, resumes);
canvas.getBoundingClientRect = () => ({ left: 0, top: 0, width: 200, height: 100 });
canvas.emit('pointermove', { clientX: 20, clientY: 30, movementX: 900, movementY: 900 });
canvas.emit('pointermove', { clientX: 32, clientY: 26, movementX: 900, movementY: 900 });
host.pulse('interact', 1);
let sample;
const input = host.input({
  map_input: (json) => {
    sample = JSON.parse(json);
    return JSON.stringify({ actions: { interact: 0.75 } });
  },
});
assert.equal(input.actions.interact, 1);
assert.deepEqual(sample.mouse_delta, [12, -4]);
assert(sample.keys.includes('KeyE'));
assert.deepEqual(host.sample().mouse_delta, [0, 0]);
assert.deepEqual(host.pulses, {});
window.emit('blur');
assert.equal(host.keys.size, 0);
window.emit('keydown', { code: 'KeyE', repeat: false });
window.emit('keyup', { code: 'KeyE' });
assert.deepEqual(host.sample().keys, ['KeyE'], 'A tap between ticks must survive one sample');
assert.deepEqual(host.sample().keys, [], 'A released tap must not repeat');
window.emit('keydown', { code: 'KeyE', repeat: false });
assert.deepEqual(host.sample().keys, ['KeyE']);
assert.deepEqual(host.sample().keys, ['KeyE'], 'Held keys remain active across ticks');
window.emit('blur');
assert.deepEqual(host.sample().keys, [], 'Focus loss clears held and pending keys');
window.emit('keydown', { code: 'KeyE', repeat: true });
assert.deepEqual(
  host.sample().keys,
  [],
  'A stale repeat cannot resurrect a key after capture loss',
);
// Registered transport input remains available with gameplay input disabled.
host.enabled = false;
let controlSamples = 0;
host.onControlSample = ({ keys }) => {
  controlSamples++;
  return keys.includes('KeyP');
};
window.emit('keydown', { code: 'KeyP', repeat: false });
window.emit('keydown', { code: 'KeyW', repeat: false });
assert.equal(controlSamples, 2);
assert.deepEqual(host.sample().keys, []);
window.emit('keydown', { code: 'KeyP', target: { tagName: 'INPUT' } });
assert.equal(controlSamples, 2, 'Editing remains isolated from pause controls');
delete host.onControlSample;
host.enabled = true;
const camera = cameraListener({ yaw: 0, pitch: Math.PI / 2, distance: 10, target: [2, 3, 4] });
assert(Math.abs(camera.eye[0] - 2) < 1e-10);
assert(Math.abs(camera.eye[1] - 13) < 1e-10);
assert(Math.abs(camera.eye[2] - 4) < 1e-10);
assert(Math.abs(camera.forward[1] + 1) < 1e-10);
assert(Math.abs(camera.up[2] + 1) < 1e-10);
const wav = new ArrayBuffer(48),
  bytes = new Uint8Array(wav),
  view = new DataView(wav),
  tag = (offset, text) => bytes.set(new TextEncoder().encode(text), offset);
tag(0, 'RIFF');
view.setUint32(4, 40, true);
tag(8, 'WAVE');
tag(12, 'fmt ');
view.setUint32(16, 16, true);
view.setUint16(20, 1, true);
view.setUint16(22, 1, true);
view.setUint32(24, 48000, true);
view.setUint32(28, 96000, true);
view.setUint16(32, 2, true);
view.setUint16(34, 16, true);
tag(36, 'data');
view.setUint32(40, 4, true);
assert.equal(wavDecodedBytes(wav), 32);
view.setUint32(40, 1000, true);
assert.throws(() => wavDecodedBytes(wav), /Truncated/);
view.setUint32(40, 4, true);
view.setUint16(22, 65535, true);
assert.throws(() => wavDecodedBytes(wav), /Unsupported/);
let requests = 0;
globalThis.fetch = async () => {
  requests++;
  return { ok: false };
};
await assert.rejects(host.loadAudio('a'.repeat(64)), /failed to load/);
await host.loadAudio('a'.repeat(64));
assert.equal(requests, 1, 'Failed decode/fetch must not retry on every frame');
const sound = 'b'.repeat(64);
host.audioBuffers.set(sound, { duration: 4 });
const snapshot = {
  tick: 60,
  entities: [{ id: 'sound', translation: [4, 5, 6] }],
  scene: {
    entities: {
      sound: {
        components: {
          'engine.audio_source@1': { asset: sound, gain: 0.5, looped: true, spatial: true },
          'engine.audio_state@1': { playing: true, position_ticks: 60, generation: 0 },
        },
      },
      ui: {
        components: {
          'engine.ui@1': {
            kind: 'button',
            text: 'source',
            rect: [12, 20, 160, 32],
            anchor: 'top_left',
            color: [1, 1, 1, 1],
            background: [0, 0, 0, 1],
            font_size: 16,
            z_index: 2,
            visible: true,
            action: 'interact',
          },
          'engine.ui_state@1': { text: 'Resolved: 42', visible: true },
        },
      },
    },
  },
};
const uiSimulation = {
  ui_layout: (request) => {
    const { viewport, scroll } = JSON.parse(request);
    assert.deepEqual(scroll, {}, 'Non-scrolling elements never receive scroll requests');
    return JSON.stringify({
      viewport,
      elements: {
        ui: {
          rect: [19, 27, 111, 33],
          clip: [19, 27, 111, 33],
          content_size: [111, 33],
          scroll: [0, 0],
          visible: true,
          interactive: true,
          z_index: 9,
        },
      },
      focus_order: ['ui'],
      diagnostics: [],
    });
  },
};
host.update(snapshot, {
  simulation: uiSimulation,
  playing: true,
  running: true,
  camera: { target: [0, 0, 0], yaw: 0, pitch: 0, distance: 10 },
});
assert.deepEqual(host.audioContext.starts, [1]);
assert.equal(host.voices.get('sound').panner.positionX.value, 4);
assert.equal(host.audioContext.listener.positionZ.value, 10);
assert.equal(host.nodes.get('ui').textContent, 'Resolved: 42');
assert.equal(
  host.nodes.get('ui').style.left,
  '19px',
  'DOM uses Rust resolved coordinates, not authored rect',
);
assert.equal(host.nodes.get('ui').style.width, '111px');
host.update(snapshot, { simulation: uiSimulation, playing: true, running: true });
assert.equal(host.audioContext.starts.length, 1, 'Unchanged generation must not retrigger sound');
snapshot.scene.entities.sound.components['engine.audio_state@1'].generation = 1;
snapshot.scene.entities.sound.components['engine.audio_state@1'].position_ticks = 0;
host.update(snapshot, { simulation: uiSimulation, playing: true, running: true });
assert.deepEqual(host.audioContext.starts, [1, 0]);
assert.equal(host.audioContext.stops, 1);
host.update(snapshot, { simulation: uiSimulation, playing: true, running: false });
assert.equal(host.voices.size, 0);
assert.equal(host.nodes.get('ui').disabled, true);
host.nodes.get('ui').emit('click');
assert.deepEqual(host.pulses, {});
host.update({ ...snapshot, scene }, { simulation: uiSimulation, playing: true, running: false });
assert.equal(host.mapsPresent, true, 'A runtime-spawned input map must become active');
assert(host.keyboardCodes.has('KeyE'));
host.update(snapshot, { simulation: uiSimulation, playing: true, running: false });
assert.equal(host.mapsPresent, false, 'Removed runtime input maps must stop intercepting keys');
host.update(snapshot, { simulation: uiSimulation, playing: false });
assert.equal(layer.hidden, true);
assert.equal(errors.length, 0);
console.log(
  JSON.stringify(
    {
      ok: true,
      checks: [
        'keyboard audio unlock and editing isolation',
        'physical sample forwarding and pulse consumption',
        'pitched camera listener',
        'WAV allocation validation',
        'failed asset retry bound',
        'audio generation, pause and spatial pose',
        'resource-bound safe UI and paused buttons',
      ],
      scope:
        'Actual GameHost with mocked browser devices/DOM. No GPU, real audio output or IndexedDB.',
    },
    null,
    2,
  ),
);

// A tap that ends before the next tick is still delivered once, at its world point.
canvas.getBoundingClientRect = () => ({ left: 10, top: 20, width: 200, height: 100 });
host.pointerWorld = (x, y) => [x * 10, y * 8, 0];
host.pointerRay = (x, y) => ({ origin: [x * 10, 10, y * 8], direction: [0, -1, 0] });
host.enabled = true;
canvas.emit('pointerdown', { button: 0, pointerType: 'touch', clientX: 110, clientY: 70 });
window.emit('pointerup', { button: 0 });
const tap = host.sample();
assert.deepEqual(tap.pointer_world, [5, 4]);
assert.deepEqual(tap.pointer_ray, { origin: [5, 10, 4], direction: [0, -1, 0] });
host.pointerRay = (x, y) => ({ origin: [x * 10 + 3, 10, y * 8 - 2], direction: [0, -1, 0] });
host.pointerWorld = (x, y) => [x * 10 + 3, y * 8 - 2, 0];
assert.deepEqual(host.sample().pointer_world, [8, 2], 'A stationary pointer follows camera motion');
host.clearInput();
assert.deepEqual(host.sample().pointer_world, [8, 2], 'A run reset preserves the observed cursor');
assert.deepEqual(
  host.sample().pointer_ray,
  { origin: [8, 10, 2], direction: [0, -1, 0] },
  'A reset resamples the retained cursor ray',
);
let contextPrevented = false;
canvas.emit('contextmenu', {
  preventDefault() {
    contextPrevented = true;
  },
});
assert(contextPrevented, 'Gameplay right-click must not open the browser menu');
window.emit('pointercancel');
assert.equal(host.sample().pointer_world, null, 'Cancelled pointer observations must not return');
assert.equal(host.sample().pointer_ray, null);
assert.deepEqual(tap.mouse_buttons, [0]);
assert.deepEqual(host.sample().mouse_buttons, []);
console.log('Pointer/touch sampling passed');

globalThis.fetch = async () => new Response(wav);
await assert.rejects(host.loadAudio('c'.repeat(64)), /SHA256 integrity check/);
console.log('Audio bytes are verified before decode');

// A destination change invalidates an in-flight decode before it can populate the
// new world's cache or report an obsolete failure through the current host.
view.setUint16(22, 1, true);
const audioDigest = new Uint8Array(await crypto.subtle.digest('SHA-256', wav));
const audioId = [...audioDigest].map((byte) => byte.toString(16).padStart(2, '0')).join('');
const asyncHost = new GameHost(new Surface('CANVAS'), new Surface());
await asyncHost.unlockAudio();
let releaseDecode, enteredDecode;
const decodeStarted = new Promise((resolve) => {
  enteredDecode = resolve;
});
asyncHost.audioContext.decodeAudioData = async () => {
  enteredDecode();
  return new Promise((resolve) => {
    releaseDecode = resolve;
  });
};
globalThis.fetch = async () => new Response(wav);
const pendingDecode = asyncHost.loadAudio(audioId);
await decodeStarted;
assert(asyncHost.audioBytes > 0, 'Pending allocation is included in the budget');
asyncHost.configure({ entities: {} });
releaseDecode({ length: 2, numberOfChannels: 1 });
assert.equal(await pendingDecode, null);
assert.equal(asyncHost.audioBytes, 0);
assert.equal(asyncHost.audioBuffers.size, 0);
assert.equal(asyncHost.audioLoads.size, 0);
asyncHost.audioContext.decodeAudioData = async () => ({ length: 2, numberOfChannels: 1 });
await asyncHost.loadAudio(audioId);
assert.equal(asyncHost.audioBytes, 8);
asyncHost.configure({ entities: {} });
assert.equal(asyncHost.audioBytes, 0);
assert.equal(asyncHost.audioBuffers.size, 0);
console.log(
  'Scene replacement invalidates pending audio decode and releases unreachable cached sounds',
);

await import('./check-game-host-ui.mjs');

const fatalDeviceErrors = [],
  isolatedAudioErrors = [];
const isolatedDevice = new GameHost(new Surface('CANVAS'), new Surface(), {
  onError: (error) => fatalDeviceErrors.push(error.message),
  onAudioError: (error) => isolatedAudioErrors.push(error.message),
});
isolatedDevice.enabled = true;
window.AudioContext = undefined;
window.emit('keydown', { code: 'KeyZ', repeat: false });
await Promise.resolve();
await Promise.resolve();
window.AudioContext = Audio;
assert.deepEqual(
  fatalDeviceErrors,
  [],
  'Audio unlock failure must not use the fatal game callback',
);
assert.deepEqual(isolatedAudioErrors, ['Web Audio is unavailable in this browser']);
assert.equal(isolatedDevice.enabled, true);
assert.equal(isolatedDevice.audioDeviceState().audio_diagnostics[0].code, 'context_failed');
console.log('Device failures use the separate audio warning callback and preserve gameplay input');

// Reserve one message slot for capture reset, retaining unsent widget edits.
host.clearInput();
for (let index = 0; index < 32; index++) {
  const entity = `00000000-0000-0000-0000-${String(index + 1).padStart(12, '0')}`;
  host.ui.widgets.pending.set(entity, { channel: 'test.widget', entity, payload: {} });
}
const contextSimulation = { has_input_contexts: () => true, map_input: () => '{"actions":{}}' };
const resetFrame = host.input(contextSimulation);
assert.equal(resetFrame.messages.length, 32);
assert.equal(resetFrame.messages[0].channel, 'engine.input_capture_reset@1');
assert.equal(host.ui.widgets.pending.size, 1);
const followingFrame = host.input(contextSimulation);
assert.equal(followingFrame.messages.length, 1);
assert.equal(followingFrame.messages[0].channel, 'test.widget');
assert.equal(host.ui.widgets.pending.size, 0);
console.log('Capture reset is delivered once without overflowing or dropping queued UI edits');

// CSS/logical coordinates, rather than browser-dependent movementX/Y units.
canvas.emit('pointermove', { clientX: 50, clientY: 50 });
assert.deepEqual(
  host.sample().mouse_delta,
  [0, 0],
  'First motion after cancel establishes an origin',
);
canvas.emit('pointermove', { clientX: 55.5, clientY: 48.25, movementX: 500, movementY: 500 });
assert.deepEqual(host.sample().mouse_delta, [5.5, -1.75]);
host.clearInput();
canvas.emit('pointermove', { clientX: 150, clientY: 90 });
assert.deepEqual(
  host.sample().mouse_delta,
  [0, 0],
  'Reset cannot turn an old position into a jump',
);
canvas.emit('pointerleave');
canvas.emit('pointermove', { clientX: 100, clientY: 50 });
assert.deepEqual(host.sample().mouse_delta, [0, 0], 'Re-entry establishes a fresh motion origin');
for (const [deltaY, deltaMode, expected] of [
  [12, 0, 12],
  [1, 1, 24],
  [-0.5, 1, -12],
  [1, 2, 100],
  [NaN, 0, 0],
  [1, 7, 0],
  [1e8, 0, 10000],
]) {
  assert.equal(wheelPixels({ deltaY, deltaMode }, 100), expected);
}
let wheelPrevented = false;
host.syncInputMaps({
  entities: {
    input: {
      components: {
        'engine.input_map@1': {
          bindings: [{ kind: 'mouse_axis', axis: 'wheel', action: 'zoom', sensitivity: 0.01 }],
        },
      },
    },
  },
});
canvas.emit('wheel', {
  deltaY: 1,
  deltaMode: 1,
  preventDefault() {
    wheelPrevented = true;
  },
});
assert.equal(host.sample().wheel, 24);
assert.equal(host.sample().wheel, 0, 'Wheel is consumed once');
assert.equal(wheelPrevented, true, 'Bound wheel input cannot also scroll the page');

// Pointer capture requires authored opt-in and a primary gesture. Device
// ownership resets must clear click/motion history and never enter saves.
let lockRequests = 0;
canvas.requestPointerLock = () => {
  lockRequests++;
  document.pointerLockElement = canvas;
  queueMicrotask(() => document.emit('pointerlockchange'));
  return Promise.resolve();
};
document.exitPointerLock = () => {
  document.pointerLockElement = null;
  queueMicrotask(() => document.emit('pointerlockchange'));
};
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
assert.equal(lockRequests, 0, 'Legacy maps never request pointer lock');
host.syncInputMaps({
  entities: {
    input: {
      components: {
        'engine.input_map@1': { pointer_lock: true, bindings: [] },
      },
    },
  },
});
canvas.emit('pointerdown', { button: 2, clientX: 50, clientY: 50 });
assert.equal(lockRequests, 0, 'Only primary gestures acquire capture');
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
await Promise.resolve();
assert.equal(host.deviceState().pointer_locked, true);
assert.deepEqual(host.sample().mouse_buttons, [], 'Acquisition cannot leak its click');
canvas.emit('pointerleave');
canvas.emit('pointermove', { movementX: 12.5, movementY: -7.25, clientX: 10000, clientY: 10000 });
assert.deepEqual(host.sample().mouse_delta, [12.5, -7.25]);
assert.deepEqual(host.sample().mouse_delta, [0, 0], 'Relative deltas are consumed once');
host.enabled = false;
await Promise.resolve();
assert.equal(host.deviceState().pointer_locked, false, 'Pause revokes capture');
host.enabled = true;
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
await Promise.resolve();
window.emit('blur');
await Promise.resolve();
assert.equal(host.deviceState().pointer_locked, false, 'Focus loss revokes capture');
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
await Promise.resolve();
host.clearInput();
await Promise.resolve();
assert.equal(host.deviceState().pointer_locked, false, 'Save/load/reset revoke capture');
host.syncInputMaps(scene);
assert.equal(host.deviceState().pointer_lock_allowed, false);

// A reset while a browser request is pending must reject a delayed grant, even
// when the same scene is still enabled and allows capture.
host.configure({
  entities: {
    input: {
      components: {
        'engine.input_map@1': { pointer_lock: true, bindings: [] },
      },
    },
  },
});
let grantLate;
canvas.requestPointerLock = () =>
  new Promise((resolve) => {
    grantLate = () => {
      document.pointerLockElement = canvas;
      document.emit('pointerlockchange');
      resolve();
    };
  });
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
assert.deepEqual(
  host.sample().mouse_buttons,
  [],
  'Pending acquisition click is consumed immediately',
);
assert.equal(host.deviceState().pointer_lock_pending, true);
host.clearInput();
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
assert.deepEqual(
  host.sample().mouse_buttons,
  [0],
  'Cancelled request leaves ordinary input usable',
);
grantLate();
await Promise.resolve();
await Promise.resolve();
assert.equal(host.deviceState().pointer_locked, false);
assert.equal(
  document.pointerLockElement,
  null,
  'Late capture cannot reacquire without a fresh gesture',
);
canvas.requestPointerLock = () => Promise.reject(new Error('denied'));
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
await Promise.resolve();
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
assert.deepEqual(host.sample().mouse_buttons, [0], 'Rejected capture falls back to ordinary input');

host.configure({
  entities: {
    input: {
      components: {
        'engine.input_map@1': { pointer_lock: true, bindings: [] },
      },
    },
  },
});
canvas.requestPointerLock = () => {
  document.pointerLockElement = canvas;
  queueMicrotask(() => document.emit('pointerlockchange'));
  return Promise.resolve();
};
canvas.emit('pointerdown', { button: 0, clientX: 50, clientY: 50 });
await Promise.resolve();
const originalUiKeyDown = host.ui.keyDown;
host.ui.keyDown = () => {
  host.ui.focused = 'menu';
  return true;
};
window.emit('keydown', { code: 'Tab', repeat: false });
await Promise.resolve();
assert.equal(
  host.deviceState().pointer_locked,
  false,
  'UI keyboard focus revokes gameplay capture',
);
assert.equal(host.ui.focused, 'menu', 'Capture release must preserve newly acquired UI focus');
assert.deepEqual(host.sample().mouse_delta, [0, 0]);
host.ui.keyDown = originalUiKeyDown;
