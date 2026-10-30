// Ship chrome for the shipping web player: splash, fatal screen, first-tap audio
// unlock, back hook and the device-pixel backing store.
//
// player.js owns the runtime (clock, input, saves, drawing). This module owns only the
// chrome around it and receives everything through mountShip(api), so it imports
// nothing and a wrapper can ship it unchanged.
//
// api = {
//   canvas, uiRoot, host,       // host.projectWorldPoints is wrapped for the inset layer
//   ready: Promise<{ label }>,  // the scene is known: the splash can name it
//   firstFrame: Promise,        // the first frame submitted after the first simulation install
//   restart(),
//   audio: { unlock(), stop() },
//   uiConsumesBack(): boolean,  // the condition under which GameHostUi consumes Escape
//   sendBack(),                 // deliver that Escape
//   display: { limit(): number, apply(width, height) }, // limit() is 0 until the renderer exists
//   persistence,                // optional: ShipPersistence (ship/persistence.js); drives the recovery
//                               // screen and flushes both saves before the fatal screen reloads
// }

const BACK_SENTINEL = 'engine-ship-back';
const GESTURES = ['pointerdown', 'pointerup', 'touchend', 'keydown'];
const FATAL_MESSAGE_LIMIT = 600;
// The fatal screen reloads once the saves complete, but never waits longer than this.
const FATAL_FLUSH_MS = 1500;

function ignoreFault() {
  // A fault reaches the player through fatal(); promise fan-out must not report it twice.
}

/**
 * Canvas backing-store size in device pixels. The browser's device-pixel content box is
 * authoritative where it exists: it is the snapped size the compositor will present, so the
 * canvas maps 1:1 to the screen. Elsewhere it is css size times devicePixelRatio. Each axis
 * is clamped by the renderer's maximum texture dimension.
 */
export function backingStoreSize({ cssWidth, cssHeight, ratio, deviceBox = null, maximum }) {
  const width = deviceBox ? deviceBox.inlineSize : cssWidth * ratio;
  const height = deviceBox ? deviceBox.blockSize : cssHeight * ratio;
  return { width: clampSide(width, maximum), height: clampSide(height, maximum) };
}

function clampSide(value, maximum) {
  return Math.min(maximum, Math.max(1, Math.round(value)));
}

function describeFault(error) {
  return String(error?.message || error).slice(0, FATAL_MESSAGE_LIMIT);
}

function mountSplash(api, document) {
  const splash = document.getElementById('splash');
  const label = document.getElementById('splash-label');
  function setSplash(visible) {
    splash.hidden = !visible;
  }
  function nameScene({ label: text }) {
    label.textContent = text;
  }
  function hideSplash() {
    setSplash(false);
  }
  api.ready.then(nameScene, ignoreFault);
  api.firstFrame.then(hideSplash, ignoreFault);
  return setSplash;
}

function mountFatal(api, platform, setSplash) {
  const { document, location } = platform;
  const panel = document.getElementById('fatal');
  const message = document.getElementById('fatal-message');
  const restart = document.getElementById('fatal-restart');
  let reloading = false;

  async function reload() {
    if (reloading) return;
    reloading = true;
    try {
      // The next boot restores from the last good save; make that save current first.
      const flushed = api.persistence?.flush('fatal');
      if (flushed) await Promise.race([flushed, wait(platform, FATAL_FLUSH_MS)]);
    } catch {
      // A flush that fails (a simulation that trapped throws on every call) still reloads:
      // the last completed save is the one boot restores.
    }
    location.reload();
  }
  restart.addEventListener('click', reload);
  return function fatal(error) {
    message.textContent = describeFault(error);
    panel.hidden = false;
    setSplash(false);
    restart.focus();
  };
}

function wait(platform, milliseconds) {
  return new Promise((resolve) => platform.setTimeout(resolve, milliseconds));
}

/**
 * The recovery screen: shown while persistence reports that a saved game failed and both
 * quarantine slots are taken. Retry runs the restore again, Export downloads every stored
 * record as one JSON file, Start new keeps everything and begins a fresh game.
 */
function mountRecovery(api, platform, setSplash) {
  const { persistence } = api;
  const { document } = platform;
  const panel = document.getElementById('recovery');
  if (!persistence || !panel) return;
  const message = document.getElementById('recovery-message');
  const status = document.getElementById('recovery-status');
  const retry = document.getElementById('recovery-retry');
  const exportSaves = document.getElementById('recovery-export');
  const startNew = document.getElementById('recovery-new');
  const buttons = [retry, exportSaves, startNew];

  function show({ active, failures = [] }) {
    panel.hidden = !active;
    if (!active) return;
    setSplash(false);
    const count = failures.length;
    message.textContent = `${count} saved ${count === 1 ? 'record' : 'records'} could not be restored. Nothing has been deleted.`;
    status.textContent = '';
    retry.focus();
  }
  async function run(action) {
    for (const button of buttons) button.disabled = true;
    try {
      status.textContent = await action();
    } catch (error) {
      status.textContent = describeFault(error);
    } finally {
      for (const button of buttons) button.disabled = false;
    }
  }
  async function download() {
    const { name, text, count } = await persistence.exportRecords();
    const link = document.createElement('a');
    link.href = platform.URL.createObjectURL(
      new platform.Blob([text], { type: 'application/json' }),
    );
    link.download = name;
    // WebKit only follows a download link that is in the document.
    panel.append(link);
    link.click();
    link.remove();
    platform.setTimeout(() => platform.URL.revokeObjectURL(link.href), 0);
    return `Exported ${count} records to ${name}.`;
  }
  async function retryRestore() {
    const { source } = await persistence.retry();
    return source === 'recovery' ? 'The saved game still cannot be restored.' : '';
  }
  async function startFresh() {
    await persistence.startNew();
    return '';
  }

  persistence.on('recovery', show);
  retry.addEventListener('click', () => run(retryRestore));
  exportSaves.addEventListener('click', () => run(download));
  startNew.addEventListener('click', () => run(startFresh));
}

function mountAudio({ host, audio }, platform) {
  const { document } = platform;

  // The first gesture creates and resumes the context. Any later gesture resumes one the
  // platform suspended or interrupted (an incoming call, another app's audio session).
  async function resumeContext() {
    const context = host.audioContext;
    if (context && context.state !== 'running' && context.state !== 'closed') {
      await context.resume();
    }
  }
  async function unlock() {
    try {
      await audio.unlock();
      await resumeContext();
    } catch (error) {
      host.reportAudio('context_failed', error?.message || String(error));
    }
  }
  function onGesture() {
    if (host.audioContext?.state !== 'running') unlock();
  }
  function onVisibilityChange() {
    if (document.hidden) audio.stop();
    else resumeContext().catch(ignoreFault);
  }
  return { onGesture, onVisibilityChange };
}

function mountBack(api, platform) {
  const { history } = platform;

  // Chrome skips history entries a page pushes before the document has had a user
  // activation, which would make Back leave the page instead of reaching popstate.
  function activated() {
    const activation = platform.navigator?.userActivation;
    return !activation || activation.hasBeenActive;
  }
  function arm() {
    if (!activated() || history.state?.[BACK_SENTINEL]) return;
    history.pushState({ [BACK_SENTINEL]: true }, '');
  }
  function onPopState(event) {
    // Landing on the sentinel (a forward step) is not a back press.
    if (event.state?.[BACK_SENTINEL]) return;
    if (api.uiConsumesBack()) {
      api.sendBack();
      arm();
      return;
    }
    // Nothing of ours wants it: the sentinel was only a stop on the way out.
    history.back();
  }
  platform.addEventListener('popstate', onPopState);
  return arm;
}

function watchPixelRatio(platform, onChange) {
  // matchMedia fires once per resolution change, so each notification arms the next query.
  function watch() {
    const query = platform.matchMedia(`(resolution: ${platform.devicePixelRatio}dppx)`);
    query.addEventListener('change', onRatioChange, { once: true });
  }
  function onRatioChange() {
    onChange();
    watch();
  }
  watch();
}

function watchBackingStore({ canvas, display }, platform) {
  let deviceBox = null;

  function fit() {
    const maximum = display.limit();
    // Until the renderer exists there is nothing to resize; boot calls fit() once it does.
    if (!maximum) return;
    const bounds = canvas.getBoundingClientRect();
    const { width, height } = backingStoreSize({
      cssWidth: bounds.width,
      cssHeight: bounds.height,
      ratio: platform.devicePixelRatio || 1,
      deviceBox,
      maximum,
    });
    if (canvas.width !== width || canvas.height !== height) display.apply(width, height);
  }
  function onResize(entries) {
    deviceBox = entries.at(-1).devicePixelContentBoxSize?.[0] ?? null;
    fit();
  }
  function onRatioChange() {
    // With a device-pixel box the observer reports the new size itself.
    if (!deviceBox) fit();
  }

  const observer = new platform.ResizeObserver(onResize);
  try {
    observer.observe(canvas, { box: 'device-pixel-content-box' });
  } catch {
    // WebKit has no device-pixel box: css size times devicePixelRatio is its backing store.
    observer.observe(canvas);
  }
  watchPixelRatio(platform, onRatioChange);
  return fit;
}

/**
 * Re-expresses a renderer projection [x, y, depth] against the UI layer. The renderer
 * normalises x and y to the full-bleed canvas, but GameHostUi hands them to the Rust layout,
 * which scales them by the layer's own box. The layer is inset by the safe areas, so without
 * this a world anchor lands offset by the inset. A point outside the layer (even outside
 * 0..1) stays valid: the layout solver accepts it, and the depth passes through unchanged.
 */
export function layerProjection({ canvasBox, layerBox, layerWidth, layerHeight }, point) {
  const [x, y, ...rest] = point;
  return [
    (canvasBox.left + x * canvasBox.width - layerBox.left) / layerWidth,
    (canvasBox.top + y * canvasBox.height - layerBox.top) / layerHeight,
    ...rest,
  ];
}

function mountWorldAnchors({ canvas, uiRoot, host }) {
  const projectToCanvas = host.projectWorldPoints;
  function projectToLayer(points) {
    const frame = {
      canvasBox: canvas.getBoundingClientRect(),
      layerBox: uiRoot.getBoundingClientRect(),
      // The same fallback GameHostUi applies to the viewport it sends to the layout.
      layerWidth: uiRoot.clientWidth || 1,
      layerHeight: uiRoot.clientHeight || 1,
    };
    return projectToCanvas(points).map((point) => point && layerProjection(frame, point));
  }
  host.projectWorldPoints = projectToLayer;
}

function preventDefault(event) {
  event.preventDefault();
}

export function mountShip(api, platform = globalThis) {
  const { document } = platform;
  const setSplash = mountSplash(api, document);
  const fatal = mountFatal(api, platform, setSplash);
  mountRecovery(api, platform, setSplash);
  const audio = mountAudio(api, platform);
  const arm = mountBack(api, platform);
  const fit = watchBackingStore(api, platform);
  mountWorldAnchors(api);

  function onGesture() {
    arm();
    audio.onGesture();
  }
  for (const type of GESTURES) platform.addEventListener(type, onGesture, { capture: true });
  document.addEventListener('visibilitychange', audio.onVisibilityChange);
  // Safari ignores user-scalable=no; its pinch gesture is cancelled here.
  document.addEventListener('gesturestart', preventDefault, { passive: false });

  return { fatal, setSplash, fit };
}
