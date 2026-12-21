// Ship shell against DOM mocks. Browser behaviour (layout, insets, audio, GPU) is
// covered by scripts/browser/check-ship-shell.mjs; this check needs only plain node.
import assert from 'node:assert/strict';
import { cp, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { backingStoreSize, layerProjection, mountShip } from '../../web/ship/ship.js';

const webDirectory = new URL('../../web/', import.meta.url);
const checks = [];

// Unhandled rejections from the splash promise fan-out would fail the run.
process.on('unhandledRejection', (error) => {
  throw error;
});

class Target {
  constructor() {
    this.listeners = new Map();
  }
  addEventListener(type, callback, options = {}) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push({ callback, options });
  }
  count(type) {
    return this.listeners.get(type)?.length ?? 0;
  }
  emit(type, event = {}) {
    const entries = [...(this.listeners.get(type) ?? [])];
    for (const entry of entries) {
      const registered = this.listeners.get(type);
      if (entry.options.once) registered.splice(registered.indexOf(entry), 1);
      entry.callback({ type, preventDefault() {}, ...event });
    }
  }
}

class Element extends Target {
  constructor(id) {
    super();
    this.id = id;
    this.hidden = false;
    this.textContent = '';
    this.focused = false;
  }
  focus() {
    this.focused = true;
  }
}

function deferred() {
  const value = {};
  value.promise = new Promise((resolve, reject) => {
    value.resolve = resolve;
    value.reject = reject;
  });
  return value;
}

// A window with the surface mountShip reads. Elements are created only for the ids
// the ship page has, so a lookup of any dev control would return null.
function makePlatform({ activated = true, pixelRatio = 3 } = {}) {
  const platform = new Target();
  const document = new Target();
  const elements = new Map(
    ['splash', 'splash-label', 'fatal', 'fatal-message', 'fatal-restart'].map((id) => [
      id,
      new Element(id),
    ]),
  );
  elements.get('fatal').hidden = true;
  document.hidden = false;
  document.getElementById = (id) => elements.get(id) ?? null;
  document.querySelector = () => {
    throw new Error('The ship shell must not look up the dev nav');
  };
  const media = [];
  Object.assign(platform, {
    document,
    elements,
    devicePixelRatio: pixelRatio,
    navigator: { userActivation: { hasBeenActive: activated } },
    reloads: 0,
    location: {
      reload() {
        platform.reloads++;
      },
    },
    history: {
      state: null,
      pushes: 0,
      backs: 0,
      pushState(state) {
        this.state = state;
        this.pushes++;
      },
      back() {
        this.backs++;
      },
    },
    media,
    matchMedia(query) {
      const list = new Target();
      list.query = query;
      media.push(list);
      return list;
    },
    observers: [],
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
        this.observed = [];
        platform.observers.push(this);
      }
      observe(target, options) {
        if (options?.box === 'device-pixel-content-box' && platform.noDevicePixelBox)
          throw new TypeError('unsupported box');
        this.observed.push({ target, options });
      }
    },
  });
  return platform;
}

function makeApi(platform, overrides = {}) {
  const ready = deferred();
  const firstFrame = deferred();
  firstFrame.promise.catch(() => {});
  const calls = { unlock: 0, stop: 0, sendBack: 0, applied: [], reported: [], projected: [] };
  const canvas = {
    width: 300,
    height: 150,
    bounds: { left: 0, top: 0, width: 390, height: 844 },
    getBoundingClientRect() {
      return this.bounds;
    },
  };
  // The UI layer: full-bleed until a test insets it by the safe areas.
  const uiRoot = {
    bounds: { left: 0, top: 0, width: 390, height: 844 },
    clientWidth: 390,
    clientHeight: 844,
    getBoundingClientRect() {
      return this.bounds;
    },
  };
  const state = { consumes: false, limit: 0, projection: [] };
  const host = {
    audioContext: null,
    reportAudio: (code, message) => calls.reported.push([code, message]),
    // The renderer's projection: canvas-normalised [x, y, depth] or null.
    projectWorldPoints(points) {
      calls.projected.push(points);
      return state.projection;
    },
  };
  const api = {
    canvas,
    uiRoot,
    host,
    ready: ready.promise,
    firstFrame: firstFrame.promise,
    restart() {},
    audio: {
      async unlock() {
        calls.unlock++;
        if (state.unlockError) throw state.unlockError;
        host.audioContext ??= {
          state: 'suspended',
          resumes: 0,
          async resume() {
            this.resumes++;
            this.state = 'running';
          },
        };
      },
      stop() {
        calls.stop++;
      },
    },
    uiConsumesBack: () => state.consumes,
    sendBack: () => calls.sendBack++,
    display: {
      limit: () => state.limit,
      apply(width, height) {
        calls.applied.push([width, height]);
        canvas.width = width;
        canvas.height = height;
      },
    },
    ...overrides,
  };
  return { api, calls, state, host, canvas, uiRoot, ready, firstFrame };
}

const tick = () => new Promise((resolve) => setImmediate(resolve));

// 1. The backing store is device pixels.
{
  const rows = [
    [1, 390, 844, 390, 844],
    [2, 390, 844, 780, 1688],
    [3, 390, 844, 1170, 2532],
    [2.625, 800, 1600, 2100, 4200],
  ];
  for (const [ratio, cssWidth, cssHeight, width, height] of rows) {
    assert.deepEqual(backingStoreSize({ cssWidth, cssHeight, ratio, maximum: 8192 }), {
      width,
      height,
    });
  }
  // A fractional css width has no integer device size: the compositor's snapped box wins.
  const naive = backingStoreSize({ cssWidth: 412, cssHeight: 914.29, ratio: 2.625, maximum: 8192 });
  assert.deepEqual(naive, { width: 1082, height: 2400 });
  const boxed = backingStoreSize({
    cssWidth: 412,
    cssHeight: 914.29,
    ratio: 2.625,
    deviceBox: { inlineSize: 1080, blockSize: 2400 },
    maximum: 8192,
  });
  assert.deepEqual(boxed, { width: 1080, height: 2400 });
  // Each axis clamps at the renderer's maximum texture dimension, and never reaches zero.
  assert.deepEqual(backingStoreSize({ cssWidth: 1000, cssHeight: 3000, ratio: 3, maximum: 2048 }), {
    width: 2048,
    height: 2048,
  });
  assert.deepEqual(backingStoreSize({ cssWidth: 0, cssHeight: 0, ratio: 3, maximum: 2048 }), {
    width: 1,
    height: 1,
  });
  checks.push('backing store: device pixels at ratios 1, 2, 3 and 2.625, snapped box, clamp');
}

// 2. The ResizeObserver, the ratio watcher and the renderer that does not exist yet.
{
  const platform = makePlatform({ pixelRatio: 3 });
  const { api, calls, state, canvas } = makeApi(platform);
  const ship = mountShip(api, platform);
  const [observer] = platform.observers;
  assert.deepEqual(observer.observed[0].options, { box: 'device-pixel-content-box' });
  // Before the renderer exists nothing is applied; boot calls fit() once it does.
  observer.callback([{}]);
  assert.deepEqual(calls.applied, []);
  state.limit = 8192;
  ship.fit();
  assert.deepEqual(calls.applied, [[1170, 2532]]);
  ship.fit();
  assert.equal(calls.applied.length, 1, 'An unchanged size is not re-applied');
  canvas.bounds = { width: 844, height: 390 };
  observer.callback([{}]);
  assert.deepEqual(calls.applied.at(-1), [2532, 1170]);
  // The snapped device-pixel box replaces css size times ratio.
  observer.callback([{ devicePixelContentBoxSize: [{ inlineSize: 2531, blockSize: 1169 }] }]);
  assert.deepEqual(calls.applied.at(-1), [2531, 1169]);
  // devicePixelRatio changes re-apply where there is no box to report them...
  assert.equal(platform.media.length, 1);
  assert.match(platform.media[0].query, /resolution: 3dppx/);
  platform.devicePixelRatio = 2;
  const before = calls.applied.length;
  platform.media[0].emit('change');
  assert.equal(calls.applied.length, before, 'With a device box the observer reports the change');
  assert.equal(platform.media.length, 2, 'Each change arms the next query');
  assert.match(platform.media[1].query, /resolution: 2dppx/);
  // ...and observer entries without the box fall back to css size times ratio.
  observer.callback([{}]);
  assert.deepEqual(calls.applied.at(-1), [1688, 780]);
  platform.devicePixelRatio = 1;
  platform.media[1].emit('change');
  assert.deepEqual(calls.applied.at(-1), [844, 390]);
  // The renderer's limit clamps what the observer asks for.
  state.limit = 1024;
  platform.devicePixelRatio = 3;
  platform.media[2].emit('change');
  assert.deepEqual(calls.applied.at(-1), [1024, 1024]);
  checks.push('backing store: observer, device box, ratio changes and renderer limit');
}
{
  const platform = makePlatform();
  platform.noDevicePixelBox = true;
  const { api } = makeApi(platform);
  mountShip(api, platform);
  assert.deepEqual(platform.observers[0].observed, [{ target: api.canvas, options: undefined }]);
  checks.push('backing store: browsers without a device-pixel box observe the css box');
}

// 3. Splash and fatal screen.
{
  const platform = makePlatform();
  const { api, ready, firstFrame } = makeApi(platform);
  const ship = mountShip(api, platform);
  const splash = platform.elements.get('splash');
  assert.equal(splash.hidden, false);
  ready.resolve({ label: 'Arena' });
  await tick();
  assert.equal(platform.elements.get('splash-label').textContent, 'Arena');
  assert.equal(splash.hidden, false, 'The scene being known does not end the splash');
  firstFrame.resolve();
  await tick();
  assert.equal(splash.hidden, true, 'The first submitted frame ends the splash');
  ship.setSplash(true);
  assert.equal(splash.hidden, false);

  const fatal = platform.elements.get('fatal');
  ship.fatal(new Error('x'.repeat(2000)));
  assert.equal(fatal.hidden, false);
  assert.equal(platform.elements.get('fatal-message').textContent.length, 600);
  assert.equal(splash.hidden, true, 'A fatal screen replaces the splash');
  assert.equal(platform.elements.get('fatal-restart').focused, true);
  platform.elements.get('fatal-restart').emit('click');
  assert.equal(platform.reloads, 1, 'Restart reloads the page');
  ship.fatal('plain failure');
  assert.equal(platform.elements.get('fatal-message').textContent, 'plain failure');
  checks.push('splash waits for the first frame; fatal shows the message and reloads');
}
{
  const platform = makePlatform();
  const { api, firstFrame } = makeApi(platform);
  mountShip(api, platform);
  firstFrame.reject(new Error('boot failed'));
  await tick();
  const splash = platform.elements.get('splash');
  assert.equal(splash.hidden, false, 'A fault leaves the splash to fatal()');
  checks.push('a boot fault is not reported twice by the splash');
}

// 3b. World-anchored UI stays on its entity when the layer is inset and the canvas is not.
{
  const near = (actual, expected, label) =>
    assert.ok(Math.abs(actual - expected) < 1e-9, `${label}: ${actual} != ${expected}`);
  // Where the layout puts an anchor: the layer's origin plus the fraction times its size.
  const placed = (layer, [x, y]) => [
    layer.bounds.left + x * layer.clientWidth,
    layer.bounds.top + y * layer.clientHeight,
  ];

  const platform = makePlatform();
  const { api, calls, state, canvas, uiRoot, host } = makeApi(platform);
  const projectToCanvas = host.projectWorldPoints;
  mountShip(api, platform);
  assert.notEqual(host.projectWorldPoints, projectToCanvas, 'The ship shell wraps the projection');

  // Portrait phone, 47 px notch above and 34 px home indicator below.
  canvas.bounds = { left: 0, top: 0, width: 390, height: 844 };
  Object.assign(uiRoot, {
    bounds: { left: 0, top: 47, width: 390, height: 763 },
    clientWidth: 390,
    clientHeight: 763,
  });
  state.projection = [[0.5, 0.1, 0.4], null, [0.25, 0.9, 0.2], [-0.2, 1.3, 0.9]];
  const points = [
    [1, 2, 3],
    [4, 5, 6],
    [7, 8, 9],
    [0, 0, 0],
  ];
  const projected = host.projectWorldPoints(points);
  assert.deepEqual(calls.projected, [points], 'The renderer is asked for the same world points');
  assert.equal(projected.length, 4);
  assert.equal(projected[1], null, 'A point behind the camera stays null');
  for (const [index, source] of state.projection.entries()) {
    if (!source) continue;
    const [px, py] = placed(uiRoot, projected[index]);
    near(px, source[0] * 390, `x of point ${index}`);
    near(py, source[1] * 844, `y of point ${index}`);
    assert.equal(projected[index][2], source[2], 'Depth passes through');
  }
  // The label at canvas y 0.1 is 84.4 css px down; unconverted it would draw 47 + 0.1 * 763.
  near(placed(uiRoot, projected[0])[1], 84.4, 'a label near the top');
  assert.ok(projected[3][0] < 0 && projected[3][1] > 1, 'Off-screen points stay outside 0..1');

  // Landscape: the next call measures the layer again, so rotation needs no re-mount.
  canvas.bounds = { left: 0, top: 0, width: 844, height: 390 };
  Object.assign(uiRoot, {
    bounds: { left: 47, top: 0, width: 750, height: 369 },
    clientWidth: 750,
    clientHeight: 369,
  });
  state.projection = [[0.1, 0.5, 0.3]];
  const [landscape] = host.projectWorldPoints([[0, 0, 0]]);
  const [lx, ly] = placed(uiRoot, landscape);
  near(lx, 84.4, 'x after rotation');
  near(ly, 195, 'y after rotation');

  // A layer that reports no size falls back to 1, as GameHostUi does for its viewport.
  Object.assign(uiRoot, { clientWidth: 0, clientHeight: 0 });
  assert.ok(
    host
      .projectWorldPoints([[0, 0, 0]])
      .flat()
      .every(Number.isFinite),
  );

  // The conversion is the identity when the layer and canvas share one box.
  const same = { left: 0, top: 0, width: 390, height: 844 };
  const frame = { canvasBox: same, layerBox: same, layerWidth: 390, layerHeight: 844 };
  assert.deepEqual(layerProjection(frame, [0.25, 0.75, 0.5]), [0.25, 0.75, 0.5]);
  checks.push('world anchors are converted from canvas to safe-area layer coordinates');
}

// 4. First-gesture audio unlock, interruptions and visibility.
{
  const platform = makePlatform();
  const { api, calls, host } = makeApi(platform);
  mountShip(api, platform);
  for (const type of ['pointerdown', 'pointerup', 'touchend', 'keydown']) {
    assert.equal(platform.listeners.get(type).at(-1).options.capture, true, type);
  }
  assert.equal(host.audioContext, null, 'No context exists before the first gesture');
  platform.emit('pointerdown');
  await tick();
  assert.equal(calls.unlock, 1);
  assert.equal(host.audioContext.state, 'running');
  platform.emit('pointerup');
  platform.emit('keydown', { code: 'KeyA' });
  await tick();
  assert.equal(calls.unlock, 1, 'A running context needs no further unlocking');

  // The OS interrupts the context (an incoming call); the next gesture resumes it.
  host.audioContext.state = 'interrupted';
  platform.emit('pointerdown');
  await tick();
  assert.equal(host.audioContext.state, 'running');
  assert.equal(host.audioContext.resumes, 2);

  // Hidden stops voices; visible resumes a context the platform suspended.
  platform.document.hidden = true;
  platform.document.emit('visibilitychange');
  assert.equal(calls.stop, 1);
  host.audioContext.state = 'suspended';
  platform.document.hidden = false;
  platform.document.emit('visibilitychange');
  await tick();
  assert.equal(host.audioContext.state, 'running');
  host.audioContext.state = 'closed';
  platform.document.emit('visibilitychange');
  await tick();
  assert.equal(host.audioContext.state, 'closed');
  checks.push('audio unlocks on the first gesture and resumes after interruptions');
}
{
  const platform = makePlatform();
  const { api, calls, state } = makeApi(platform);
  state.unlockError = new Error('Web Audio is unavailable in this browser');
  mountShip(api, platform);
  platform.emit('keydown');
  await tick();
  const unavailable = 'Web Audio is unavailable in this browser';
  assert.deepEqual(calls.reported, [['context_failed', unavailable]]);
  checks.push('an audio failure is reported to the host, never thrown');
}

// 5. The back hook.
{
  const platform = makePlatform({ activated: false });
  const { api, calls, state } = makeApi(platform);
  mountShip(api, platform);
  const history = platform.history;
  platform.emit('pointerdown');
  assert.equal(history.pushes, 0, 'No sentinel before the first user activation');
  platform.navigator.userActivation.hasBeenActive = true;
  platform.emit('pointerup');
  platform.emit('touchend');
  assert.equal(history.pushes, 1, 'One sentinel, however many gestures follow');
  assert.ok(history.state['engine-ship-back']);

  // Back while the UI would consume Escape: deliver it, keep the page, re-arm.
  state.consumes = true;
  history.state = null; // the browser popped the sentinel
  platform.emit('popstate', { state: null });
  assert.equal(calls.sendBack, 1);
  assert.equal(history.pushes, 2);
  assert.equal(history.backs, 0);

  // Back with nothing to consume: the browser's back proceeds.
  state.consumes = false;
  history.state = null;
  platform.emit('popstate', { state: null });
  assert.equal(calls.sendBack, 1);
  assert.equal(history.pushes, 2);
  assert.equal(history.backs, 1);

  // Stepping forward onto the sentinel is not a back press.
  platform.emit('popstate', { state: { 'engine-ship-back': true } });
  assert.equal(history.backs, 1);
  assert.equal(calls.sendBack, 1);
  checks.push('back follows uiConsumesBack and keeps a single history sentinel');
}

// 6. The ship page and module carry no dev chrome.
{
  const html = await readFile(new URL('ship/index.html', webDirectory), 'utf8');
  assert.match(html, /<html[^>]*data-shell="ship"/);
  assert.match(html, /viewport-fit=cover/);
  assert.doesNotMatch(html, /<nav\b/);
  assert.doesNotMatch(html, /<dialog\b/);
  for (const id of ['pause', 'restart', 'save', 'load', 'save-slot', 'sound', 'fullscreen']) {
    assert.doesNotMatch(html, new RegExp(`id="${id}"`), id);
  }
  assert.doesNotMatch(html, /progress-|playtest/);
  for (const id of ['canvas', 'game-ui', 'splash', 'fatal', 'fatal-restart']) {
    assert.match(html, new RegExp(`id="${id}"`), id);
  }
  const ship = await readFile(new URL('ship/ship.js', webDirectory), 'utf8');
  assert.doesNotMatch(ship, /^\s*import\b|\bimport\(/m, 'ship.js imports nothing');
  const css = await readFile(new URL('ship/ship.css', webDirectory), 'utf8');
  assert.match(css, /env\(safe-area-inset-top/);
  assert.match(css, /touch-action: none/);
  assert.match(css, /overscroll-behavior: none/);
  checks.push('ship page has no nav or dev controls; ship.js imports nothing');
}

// 7. player.js in each shell, with the dev panels absent from the export.
// The module runs against mocks; the missing wasm bindings end boot with a fault,
// which is the first thing that differs between a lazy and a static panel import.
// web/pkg is git-ignored output of scripts/build-web.sh, so the copy always leaves
// it out: with it, boot would go on to fetch the manifest, which node cannot do.
{
  const exported = await mkdtemp(join(tmpdir(), 'ship-shell-'));
  try {
    const devOnly = /(playtest-panel|playtest\.css|progress-panel|progress-cloud)/;
    const bindings = fileURLToPath(new URL('pkg', webDirectory));
    await cp(new URL('.', webDirectory), exported, {
      recursive: true,
      filter: (source) => source !== bindings && !devOnly.test(source),
    });
    const player = pathToFileURL(join(exported, 'player.js'));

    class Surface extends Target {
      constructor(tag = 'DIV') {
        super();
        this.tagName = tag;
        this.style = {};
        this.dataset = {};
        this.hidden = false;
        this.textContent = '';
      }
      append() {}
      appendChild() {}
      remove() {}
      focus() {}
      setAttribute() {}
    }
    const page = new Map();
    const dom = (ids) => {
      for (const id of ids) page.set(id, new Surface());
    };
    const html = { dataset: {} };
    dom(['canvas', 'game-ui', 'game', 'splash', 'splash-label', 'fatal', 'fatal-message']);
    dom(['fatal-restart']);
    page.get('canvas').getBoundingClientRect = () => ({ width: 390, height: 844 });
    Object.assign(globalThis, {
      window: globalThis,
      location: { search: '', pathname: '/index.html' },
      matchMedia: () => new Target(),
      ResizeObserver: class {
        observe() {}
      },
      requestAnimationFrame() {},
      history: { state: null, pushState() {}, back() {} },
      devicePixelRatio: 3,
    });
    for (const name of ['addEventListener']) globalThis[name] = Target.prototype[name];
    globalThis.listeners = new Map();
    const documentTarget = new Surface();
    Object.assign(documentTarget, {
      documentElement: html,
      getElementById: (id) => page.get(id) ?? null,
      querySelector: () => null,
      createElement: (tag) => new Surface(tag.toUpperCase()),
    });
    globalThis.document = documentTarget;

    html.dataset.shell = 'ship';
    await import(`${player.href}?shell=ship`);
    const shipKeys = Object.keys(globalThis.enginePlayer).sort();
    await assert.rejects(globalThis.enginePlayer.ready, (error) => {
      assert.match(String(error.message), /engine_web\.js|pkg/);
      return true;
    });
    const fatal = page.get('fatal');
    assert.equal(fatal.hidden, false, 'A boot fault shows the ship fatal screen');
    assert.match(page.get('fatal-message').textContent, /engine_web\.js|pkg/);
    assert.equal(page.get('splash').hidden, true);

    // The dev shell on the same export reaches for its panel and cannot find it.
    html.dataset.shell = 'dev';
    dom(['loading', 'error', 'pause', 'restart', 'sound', 'save', 'load', 'save-slot']);
    dom(['save-status', 'game-title', 'progress-saves', 'progress-close', 'fullscreen']);
    documentTarget.querySelector = () => new Surface('NAV');
    delete globalThis.enginePlayer;
    await import(`${player.href}?shell=dev`);
    const devKeys = Object.keys(globalThis.enginePlayer).sort();
    await assert.rejects(globalThis.enginePlayer.ready, (error) => {
      assert.match(String(error.message), /playtest-panel/);
      return true;
    });
    assert.deepEqual(shipKeys, devKeys, 'enginePlayer keeps every key in both shells');
    checks.push('ship player.js runs without dev controls and never loads the dev panels');
  } finally {
    await rm(exported, { recursive: true, force: true });
  }
}

console.log(JSON.stringify({ ok: true, checks }, null, 2));
