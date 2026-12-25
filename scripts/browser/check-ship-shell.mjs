// Real-browser acceptance of the web ship shell on an exported player. It drives phone
// viewports with an emulated device pixel ratio and safe areas on WebGL2 and WebGPU
// (Chromium) and WebGL2 (WebKit), and saves one screenshot per case for the Opus gate.
// Needs the I-3 Wasm build and the I-4 Playwright browsers. Mocked DOM behaviour is
// covered by check-ship-shell-host.mjs.
//
// Chromium is launched once per pixel ratio with --force-device-scale-factor. Playwright's
// deviceScaleFactor alone (CDP emulation) sets devicePixelRatio but leaves the
// device-pixel content box at css size, so the shell would size the backing store at
// css pixels (EI-095). With the flag the box is the real device size, and the shell's
// snapped-box path is what Chromium exercises; WebKit has no box and exercises the
// css x devicePixelRatio fallback.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { loadBrowserTools } from './browser-tools.mjs';
import {
  argumentsMap,
  boundedInteger,
  launchBrowser,
  staticServer,
  withTimeout,
} from './performance-browser.mjs';

const VIEWPORTS = [
  { width: 390, height: 844, dpr: 3 },
  { width: 412, height: 915, dpr: 2.625 },
];
const INSETS = { top: 47, right: 0, bottom: 34, left: 0 };
const OMITTED_MODULES = [
  '/player.html',
  '/playtest-panel.js',
  '/playtest.css',
  '/progress-panel.js',
  '/progress-cloud.js',
  '/progress-cloud-panel.js',
];
const DEV_CONTROLS = [
  'nav',
  '#pause',
  '#restart',
  '#save',
  '#save-slot',
  '#load',
  '#progress-saves',
  '#progress-dialog',
  '#sound',
  '#fullscreen',
  '#game-title',
  '.playtest-panel',
].join(',');
const SENTINEL = 'engine-ship-back';

const options = argumentsMap();
if (!options.has('export') || !options.has('output'))
  throw new Error(
    'Usage: node scripts/browser/check-ship-shell.mjs --export SHIP_EXPORT --output NEW_DIR [--backend both|webgl|webgpu] [--browser chromium,webkit] [--modal-export SHIP_EXPORT_OF_MODAL_FIXTURE] [--timeout-ms N]',
  );
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const report = { passed: false, scope: 'ship shell in real browsers', cases: [] };

function record(row, name, passed, detail = null) {
  row.checks.push({ name, passed: Boolean(passed), ...(detail === null ? {} : { detail }) });
}

function backendsFor(kind, requested) {
  const all = requested === 'both' ? ['webgl', 'webgpu'] : [requested];
  // WebKit's iOS-like run is WebGL2 only; WebGPU is Chromium's.
  return kind === 'webkit' ? all.filter((backend) => backend === 'webgl') : all;
}

function viewportsFor(kind) {
  // The WebKit run is the iOS-like one: DPR 3 only.
  return kind === 'webkit' ? VIEWPORTS.slice(0, 1) : VIEWPORTS;
}

// Chromium's launch flags for pages that report the device-pixel box at a ratio.
function scaleArgs(ratio) {
  return [`--force-device-scale-factor=${ratio}`];
}

function launchFor(kind, ratio) {
  if (kind === 'webkit') return loadBrowserTools().webkit.launch();
  return launchBrowser({ args: scaleArgs(ratio) });
}

async function openPage(browser, kind, viewport, timeout) {
  const context = await browser.newContext({
    viewport: { width: viewport.width, height: viewport.height },
    deviceScaleFactor: viewport.dpr,
    isMobile: true,
    hasTouch: true,
  });
  const page = await context.newPage();
  page.setDefaultTimeout(timeout);
  const seen = { requests: [], errors: [] };
  page.on('request', (request) => seen.requests.push(new URL(request.url()).pathname));
  page.on('pageerror', (error) => seen.errors.push(`pageerror: ${error.message}`));
  page.on('response', (response) => {
    if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
      seen.errors.push(`HTTP ${response.status()} ${response.url()}`);
  });
  if (kind === 'chromium') {
    try {
      const session = await context.newCDPSession(page);
      await session.send('Emulation.setSafeAreaInsetsOverride', { insets: INSETS });
    } catch {
      // The css-variable path below covers Chromium builds without the override.
    }
  }
  return { context, page, seen };
}

// env(safe-area-inset-*) is real where the browser emulates it; elsewhere ship.css reads
// the --ship-inset-* overrides it documents for exactly this purpose.
async function ensureInsets(page) {
  const probed = await page.evaluate(() => {
    const probe = document.createElement('div');
    probe.style.cssText = 'position:fixed;padding-top:env(safe-area-inset-top, 0px)';
    document.body.append(probe);
    const top = parseFloat(getComputedStyle(probe).paddingTop);
    probe.remove();
    return top;
  });
  if (probed === INSETS.top) return 'env';
  await page.addStyleTag({
    content: `:root{--ship-inset-top:${INSETS.top}px;--ship-inset-right:${INSETS.right}px;--ship-inset-bottom:${INSETS.bottom}px;--ship-inset-left:${INSETS.left}px}`,
  });
  return 'css-variable';
}

function measureLayout(devSelector) {
  const rect = (node) => {
    const box = node.getBoundingClientRect();
    return { left: box.left, top: box.top, right: box.right, bottom: box.bottom };
  };
  const canvas = document.getElementById('canvas');
  const root = document.documentElement;
  return {
    viewport: { width: innerWidth, height: innerHeight },
    ratio: devicePixelRatio,
    canvas: rect(canvas),
    ui: rect(document.getElementById('game-ui')),
    controls: [...document.querySelectorAll('.game-ui-element')]
      .filter((node) => getComputedStyle(node).display !== 'none')
      .map(rect),
    scroll: { width: root.scrollWidth, height: root.scrollHeight },
    overscroll: getComputedStyle(root).overscrollBehaviorY,
    touchAction: getComputedStyle(canvas).touchAction,
    userSelect: getComputedStyle(document.body).userSelect,
    backing: { width: canvas.width, height: canvas.height },
    devControls: document.querySelectorAll(devSelector).length,
  };
}

function observeDeviceBox() {
  return new Promise((done) => {
    try {
      const observer = new ResizeObserver((entries) => {
        const box = entries[0].devicePixelContentBoxSize?.[0];
        observer.disconnect();
        done(box ? { width: box.inlineSize, height: box.blockSize } : null);
      });
      observer.observe(document.getElementById('canvas'), { box: 'device-pixel-content-box' });
    } catch {
      done(null);
    }
  });
}

// The page reports hidden (or visible again) while requestAnimationFrame keeps running,
// so draw() still runs and its own visibility gate is what keeps ticks from advancing.
function reportHidden(hidden) {
  if (hidden) Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
  else delete document.hidden;
  document.dispatchEvent(new Event('visibilitychange'));
}

// Stand in for the platform backgrounding the page: rAF stops, the page reports hidden.
function hidePage() {
  window.__shipRaf = window.requestAnimationFrame;
  window.__shipPending = [];
  window.requestAnimationFrame = (callback) => window.__shipPending.push(callback);
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => true });
  document.dispatchEvent(new Event('visibilitychange'));
}

// The first visible frame after the wait, with the ticks it ran.
function showPage() {
  const before = enginePlayer.progress();
  delete document.hidden;
  window.requestAnimationFrame = window.__shipRaf;
  document.dispatchEvent(new Event('visibilitychange'));
  const pending = window.__shipPending.splice(0);
  for (const callback of pending) callback(performance.now());
  const after = enginePlayer.progress();
  return {
    pending: pending.length,
    ticks: after.tick - before.tick,
    frames: after.frames - before.frames,
  };
}

async function waitFrames(page, count, timeout) {
  const start = await page.evaluate(() => enginePlayer.progress().frames);
  await page.waitForFunction((frames) => enginePlayer.progress().frames >= frames, start + count, {
    timeout,
  });
}

async function checkShipPage({ browser, kind, backend, viewport, server, timeout }) {
  const id = `${kind}-${backend}-${viewport.width}x${viewport.height}`;
  const row = { id, browser: kind, backend, viewport, passed: false, checks: [] };
  if (kind === 'chromium') row.launch_args = scaleArgs(viewport.dpr);
  report.cases.push(row);
  const { context, page, seen } = await openPage(browser, kind, viewport, timeout);
  try {
    await page.addInitScript(() => {
      document.addEventListener('DOMContentLoaded', () => {
        const splash = document.getElementById('splash');
        window.__splashAtLoad = splash && getComputedStyle(splash).display !== 'none';
      });
    });
    await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
      waitUntil: 'domcontentloaded',
      timeout,
    });
    row.inset_source = await ensureInsets(page);
    record(row, 'splash is visible at load', await page.evaluate(() => window.__splashAtLoad));
    await page.waitForFunction(() => Boolean(window.enginePlayer), null, { timeout });
    row.ready = await withTimeout(
      page.evaluate(() => enginePlayer.ready),
      timeout,
      'Ship ready',
    );
    await waitFrames(page, 3, timeout);
    record(
      row,
      'backend matches the request',
      row.ready.backend === (backend === 'webgl' ? 'Gl' : 'BrowserWebGpu'),
      row.ready.backend,
    );
    const splash = await page.evaluate(() => {
      const node = document.getElementById('splash');
      return { hidden: node.hidden, display: getComputedStyle(node).display };
    });
    record(row, 'splash is gone after the first frame', splash.hidden && splash.display === 'none');
    record(
      row,
      'fatal screen is hidden while healthy',
      !(await page.locator('#fatal').isVisible()),
    );

    // No dev chrome in the DOM or on the wire.
    const layout = await page.evaluate(measureLayout, DEV_CONTROLS);
    record(row, 'no nav or dev control in the DOM', layout.devControls === 0, layout.devControls);
    const requested = seen.requests.filter((path) => OMITTED_MODULES.includes(path));
    record(row, 'no request for an omitted dev module', requested.length === 0, requested);
    record(row, 'no browser error or failed request', seen.errors.length === 0, seen.errors);

    // The canvas is full-bleed; the UI layer is inset by the safe areas.
    const { viewport: size, canvas, ui } = layout;
    const near = (a, b) => Math.abs(a - b) <= 0.5;
    record(
      row,
      'canvas box equals the viewport',
      near(canvas.left, 0) &&
        near(canvas.top, 0) &&
        near(canvas.right, size.width) &&
        near(canvas.bottom, size.height),
      canvas,
    );
    record(
      row,
      '#game-ui is inset by the safe areas',
      near(ui.top, INSETS.top) &&
        near(ui.bottom, size.height - INSETS.bottom) &&
        near(ui.left, INSETS.left) &&
        near(ui.right, size.width - INSETS.right),
      { ui, insets: INSETS, source: row.inset_source },
    );
    const inside = layout.controls.every(
      (box) =>
        box.left >= ui.left - 1 &&
        box.right <= ui.right + 1 &&
        box.top >= ui.top - 1 &&
        box.bottom <= ui.bottom + 1,
    );
    record(row, 'every visible UI control is inside the safe area', inside, layout.controls.length);
    record(
      row,
      'no scrollbars, overscroll or selection; the canvas takes all touch',
      layout.scroll.width <= size.width &&
        layout.scroll.height <= size.height &&
        layout.overscroll === 'none' &&
        layout.touchAction === 'none' &&
        layout.userSelect === 'none',
      layout,
    );

    // Backing store: device pixels. The expected size is css size times devicePixelRatio,
    // computed here rather than read from the observer the shell trusts, so a device box
    // that reports css pixels fails it. 1 px allows for the compositor's edge snapping.
    const box = await page.evaluate(observeDeviceBox);
    row.device_pixel_content_box = box;
    const { backing } = layout;
    const expected = {
      width: Math.round((canvas.right - canvas.left) * layout.ratio),
      height: Math.round((canvas.bottom - canvas.top) * layout.ratio),
    };
    const snapped = (a, b) => Math.abs(a - b) <= 1;
    record(
      row,
      'canvas.width x height equals css size x devicePixelRatio (within 1 px)',
      layout.ratio === viewport.dpr &&
        snapped(backing.width, expected.width) &&
        snapped(backing.height, expected.height),
      { backing, expected, ratio: layout.ratio, box_supported: box !== null },
    );
    // Where the browser reports the compositor's snapped box, the shell uses it exactly.
    record(
      row,
      kind === 'chromium'
        ? 'Chromium reports a device-pixel box and the backing store equals it'
        : 'the backing store equals the device-pixel box where one is reported',
      box === null
        ? kind !== 'chromium'
        : backing.width === box.width && backing.height === box.height,
      { backing, box },
    );

    await page.screenshot({ path: resolve(output, `ship-${id}.png`) });
    // The same frame with the emulated notch and home-indicator areas drawn over it.
    await page.evaluate((insets) => {
      const overlay = document.createElement('div');
      overlay.id = 'inset-overlay';
      overlay.style.cssText = `position:fixed;inset:0;z-index:99;pointer-events:none;
        border-top:${insets.top}px solid rgba(255,0,0,.35);
        border-bottom:${insets.bottom}px solid rgba(255,0,0,.35);box-sizing:border-box`;
      document.body.append(overlay);
    }, INSETS);
    await page.screenshot({ path: resolve(output, `ship-${id}-insets.png`) });
    await page.evaluate(() => document.getElementById('inset-overlay').remove());

    // Audio: no context before the first tap, a running one after it.
    const before = await page.evaluate(() => enginePlayer.progress().devices.audio_context);
    record(
      row,
      'audio is locked before the first tap',
      ['locked', 'suspended'].includes(before),
      before,
    );
    await page.touchscreen.tap(Math.round(viewport.width / 2), Math.round(viewport.height * 0.7));
    const unlocked = await page
      .waitForFunction(() => enginePlayer.progress().devices.audio_context === 'running', null, {
        timeout: 5000,
      })
      .then(
        () => true,
        () => false,
      );
    record(row, 'audio is running after the first tap', unlocked);

    // Throttle: a hidden page ticks and draws nothing, and returns without a catch-up burst.
    // First the player's own gate: frames keep arriving, ticks do not, and ticking resumes
    // once the page is visible (so the game was not idle for another reason).
    await page.evaluate(reportHidden, true);
    const gatedAt = await page.evaluate(() => enginePlayer.progress());
    await page.waitForTimeout(1000);
    const gatedFor = await page.evaluate(() => enginePlayer.progress());
    await page.evaluate(reportHidden, false);
    await waitFrames(page, 10, timeout);
    const resumed = await page.evaluate(() => enginePlayer.progress());
    record(
      row,
      'draw() advances no tick while the page reports hidden, though frames still run',
      gatedFor.tick === gatedAt.tick &&
        gatedFor.frames > gatedAt.frames &&
        resumed.tick > gatedFor.tick,
      {
        before: [gatedAt.tick, gatedAt.frames],
        hidden: [gatedFor.tick, gatedFor.frames],
        visible: [resumed.tick, resumed.frames],
      },
    );
    // Then the platform's part: rAF stops while hidden (stubbed here), so nothing is drawn.
    await page.evaluate(hidePage);
    await page.waitForTimeout(200);
    const hiddenAt = await page.evaluate(() => enginePlayer.progress());
    await page.waitForTimeout(3000);
    const hiddenFor = await page.evaluate(() => enginePlayer.progress());
    record(
      row,
      'with rAF stopped (harness stand-in), a hidden page advances no tick or frame in 3 s',
      hiddenFor.tick === hiddenAt.tick && hiddenFor.frames === hiddenAt.frames,
      { before: [hiddenAt.tick, hiddenAt.frames], after: [hiddenFor.tick, hiddenFor.frames] },
    );
    const returned = await page.evaluate(showPage);
    record(
      row,
      'the first visible frame runs at most 4 ticks',
      returned.ticks <= 4 && returned.pending > 0,
      returned,
    );
    await waitFrames(page, 3, timeout);

    // Back: a focused UI element consumes it; otherwise the browser's back leaves.
    await page.evaluate(() => {
      window.__shipMarker = 'alive';
    });
    await page.keyboard.press('Tab');
    const focused = await page.evaluate(() => enginePlayer.uiState().focused);
    if (focused === null) {
      record(row, 'back with a focused UI element (fixture has none to focus)', true, 'skipped');
    } else {
      const armed = await page.evaluate((key) => Boolean(history.state?.[key]), SENTINEL);
      record(row, 'a history sentinel exists after the first gesture', armed);
      await page.goBack();
      await page.waitForTimeout(300);
      const stayed = await page.evaluate(() => ({
        marker: window.__shipMarker,
        focused: enginePlayer.uiState().focused,
      }));
      // Whether Escape also cleared the focus depends on the game's own Escape mapping.
      const stays = stayed.marker === 'alive';
      record(row, 'back with a focused element stays on the page', stays, stayed);
      const rearmed = await page.evaluate((key) => Boolean(history.state?.[key]), SENTINEL);
      record(row, 'the sentinel is pushed again', rearmed);
    }
    await page.goBack();
    await page.waitForURL('about:blank', { timeout: 5000 }).catch(() => {});
    record(
      row,
      'back with nothing to consume leaves the page',
      page.url() === 'about:blank',
      page.url(),
    );

    row.passed = row.checks.every((check) => check.passed);
  } catch (error) {
    row.error = String(error);
    await page
      .screenshot({ path: resolve(output, `ship-${id}-failure.png`), timeout: 5000 })
      .catch(() => {});
  } finally {
    await context.close();
  }
  return row;
}

// A fault reaches the fatal screen: the exported scene is withheld, which boot
// reports through the same fail() path as a runtime fault.
async function checkFatal({ browser, kind, server, timeout }) {
  const viewport = VIEWPORTS[0];
  const row = { id: `${kind}-fatal`, browser: kind, viewport, passed: false, checks: [] };
  report.cases.push(row);
  const { context, page } = await openPage(browser, kind, viewport, timeout);
  try {
    await page.route('**/scene.json', (route) =>
      route.fulfill({ status: 404, contentType: 'text/plain', body: 'withheld' }),
    );
    await page.goto(`${server.url}/?backend=webgl`, { waitUntil: 'domcontentloaded', timeout });
    await page.locator('#fatal').waitFor({ state: 'visible', timeout });
    const state = await page.evaluate(() => ({
      message: document.getElementById('fatal-message').textContent,
      splash: document.getElementById('splash').hidden,
      title: document.getElementById('fatal-title').textContent,
    }));
    record(row, 'a fault shows #fatal with its message', /scene\.json/.test(state.message), state);
    record(row, 'the splash is gone behind it', state.splash);
    const rejected = await page.evaluate(() =>
      enginePlayer.ready.then(
        () => false,
        () => true,
      ),
    );
    record(row, 'enginePlayer.ready rejects', rejected);
    await page.evaluate(() => {
      window.__shipMarker = 'before reload';
    });
    await page.locator('#fatal-restart').click();
    await page.waitForFunction(() => window.__shipMarker === undefined, null, { timeout: 10000 });
    await page.locator('#fatal').waitFor({ state: 'visible', timeout });
    record(row, 'Restart reloads the page', true);
    row.passed = row.checks.every((check) => check.passed);
  } catch (error) {
    row.error = String(error);
  } finally {
    await context.close();
  }
}

// The Arena modal fixture: back must be consumed (Escape reaches the host) and the page stays.
async function checkModalBack({ browser, kind, server, timeout }) {
  const viewport = VIEWPORTS[0];
  const row = { id: `${kind}-modal-back`, browser: kind, viewport, passed: false, checks: [] };
  report.cases.push(row);
  const { context, page } = await openPage(browser, kind, viewport, timeout);
  try {
    await page.goto(`${server.url}/?backend=webgl&measure=1`, {
      waitUntil: 'domcontentloaded',
      timeout,
    });
    await page.waitForFunction(() => Boolean(window.enginePlayer), null, { timeout });
    await withTimeout(
      page.evaluate(() => enginePlayer.ready),
      timeout,
      'Modal ready',
    );
    await waitFrames(page, 3, timeout);
    const modal = await page.evaluate(() => Boolean(enginePlayer.uiState().routing?.active_modal));
    record(row, 'the fixture has an active modal', modal);
    await page.touchscreen.tap(Math.round(viewport.width / 2), Math.round(viewport.height * 0.7));
    await page.evaluate(() => {
      window.__shipMarker = 'alive';
    });
    await page.goBack();
    await page.waitForTimeout(300);
    const after = await page.evaluate(() => ({
      marker: window.__shipMarker,
      modal: Boolean(enginePlayer.uiState().routing?.active_modal),
    }));
    // The fixture's modal scope has no close action, so Escape is swallowed and it stays open.
    record(row, 'back with a modal open stays on the page', after.marker === 'alive', after);
    row.passed = row.checks.every((check) => check.passed);
  } catch (error) {
    row.error = String(error);
  } finally {
    await context.close();
  }
}

const servers = [];
const browsers = [];
try {
  const requested = String(options.get('backend') || 'both').replace(/^webgl2$/, 'webgl');
  assert(['both', 'webgl', 'webgpu'].includes(requested), 'Backend must be both, webgl or webgpu');
  const kinds = String(options.get('browser') || 'chromium')
    .split(',')
    .map((kind) => kind.trim());
  assert(
    kinds.every((kind) => ['chromium', 'webkit'].includes(kind)),
    'Browser must be chromium, webkit or both',
  );
  const timeout = boundedInteger(options, 'timeout-ms', 120000, 1, 3600000);
  const directory = resolve(String(options.get('export')));
  const server = await staticServer(directory, { verifyAssetHashes: true });
  servers.push(server);
  const modalServer = options.has('modal-export')
    ? await staticServer(resolve(String(options.get('modal-export'))), { verifyAssetHashes: true })
    : null;
  if (modalServer) servers.push(modalServer);
  const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json'), 'utf8'));
  assert.equal(manifest.shell, 'ship', 'The export must be written with --shell ship');
  for (const kind of kinds) {
    for (const viewport of viewportsFor(kind)) {
      const browser = await launchFor(kind, viewport.dpr);
      browsers.push(browser);
      report[`${kind}_version`] = browser.version();
      for (const backend of backendsFor(kind, requested)) {
        await checkShipPage({ browser, kind, backend, viewport, server, timeout });
      }
      // The fatal and modal cases run at the first viewport, on the browser at its ratio.
      if (viewport === VIEWPORTS[0]) {
        await checkFatal({ browser, kind, server, timeout });
        if (modalServer) await checkModalBack({ browser, kind, server: modalServer, timeout });
      }
      browsers.pop();
      await browser.close();
    }
  }
  assert.deepEqual(server.integrityErrors, [], 'Export asset integrity failure');
  report.passed = report.cases.length > 0 && report.cases.every((row) => row.passed);
} catch (error) {
  report.error = String(error);
} finally {
  for (const browser of browsers) await browser.close();
  for (const server of servers) await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
