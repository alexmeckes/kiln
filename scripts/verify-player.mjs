// Real exported-player smoke checks. Optional trusted game hooks use physical
// browser input; the default smoke does not claim a gameplay win or audible sound.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { checkLayout, uiPolicy } from './dev/ui-checks.mjs';
import {
  argumentsMap,
  boundedInteger,
  captureScreenshot,
  launchBrowser,
  staticServer,
  withTimeout,
} from './browser/performance-browser.mjs';

const options = argumentsMap();
if (!options.has('export') || !options.has('output'))
  throw new Error(
    'Usage: node scripts/verify-player.mjs --export DIR --output NEW_DIR [--backend both|webgl|webgpu|auto] [--check GAME_CHECK.mjs]',
  );
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const report = { passed: false, scope: 'exported-player smoke', backends: [] };
let server, browser;
try {
  const requested = String(options.get('backend') || 'both').replace(/^webgl2$/, 'webgl');
  assert(
    ['both', 'webgl', 'webgpu', 'auto'].includes(requested),
    'Backend must be both, auto, webgpu, or webgl (webgl2 is an alias)',
  );
  const timeout = boundedInteger(options, 'timeout-ms', 120000, 1, 3600000);
  const directory = resolve(String(options.get('export')));
  const policy = uiPolicy(
    options.has('ui-policy')
      ? JSON.parse(await readFile(String(options.get('ui-policy')), 'utf8'))
      : {},
  );
  report.ui_policy = policy;
  const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json'), 'utf8'));
  assert.equal(manifest.package_kind, 'standalone_player');
  report.build_id = manifest.application_build?.build_id;
  assert.equal(typeof report.build_id, 'string', 'A compiled manifest export is required');
  const hook = options.has('check')
    ? await import(pathToFileURL(resolve(String(options.get('check')))))
    : null;
  if (hook) {
    assert.equal(
      typeof hook.check,
      'function',
      'Browser hook must export async check({page, backend, output})',
    );
    report.scope += ' plus trusted game hook';
  }
  server = await staticServer(directory, { verifyAssetHashes: true });
  browser = await launchBrowser();
  report.browser = browser.version();
  for (const backend of requested === 'both' ? ['webgl', 'webgpu'] : [requested]) {
    const row = { backend, passed: false, errors: [], aborted_requests: [], capture_retries: 0 };
    report.backends.push(row);
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    page.setDefaultTimeout(timeout);
    page.on('pageerror', (error) => row.errors.push(error.message));
    page.on('response', (response) => {
      if (response.status() >= 400 && !response.url().endsWith('/favicon.ico'))
        row.errors.push(`HTTP ${response.status()} ${response.url()}`);
    });
    page.on('requestfailed', (request) => {
      const reason = request.failure()?.errorText;
      // Reload/navigation cancels the previous document's in-flight requests.
      // Keep that evidence without calling a healthy replacement a network fault.
      // Required startup assets still must satisfy ready, frames and fault checks.
      const observations = reason === 'net::ERR_ABORTED' ? row.aborted_requests : row.errors;
      observations.push(`${request.url()}: ${reason}`);
    });
    // Observe the player's own counters without depending on a second animation
    // callback being scheduled in a shared or background browser context.
    const poll = { timeout, polling: 50 };
    let stage = 'navigation';
    const capture = async (name) => {
      const path = resolve(output, `${backend}-${name}.png`);
      row.capture_retries += await captureScreenshot(page, { path });
    };
    try {
      // Studio polling and asset requests need not become network-idle. The
      // player's promise resolves only after assets and the first submitted frame.
      await page.goto(`${server.url}/?backend=${backend}&measure=1`, {
        waitUntil: 'domcontentloaded',
        timeout,
      });
      stage = 'player';
      await page.waitForFunction(() => !!window.enginePlayer, null, poll);
      stage = 'readiness';
      row.ready = await withTimeout(
        page.evaluate(() => window.enginePlayer.ready),
        timeout,
        'Player readiness',
      );
      assert.equal(row.ready.build_id, report.build_id, 'Browser loaded a different build');
      if (backend === 'webgl') assert.equal(row.ready.backend, 'Gl');
      if (backend === 'webgpu') assert.equal(row.ready.backend, 'BrowserWebGpu');
      stage = 'progress';
      const initial = await page.evaluate(() => enginePlayer.progress());
      await page.waitForFunction(
        (before) =>
          enginePlayer.progress().frames >= before.frames + 3 &&
          enginePlayer.progress().tick > before.tick,
        initial,
        poll,
      );
      assert.equal(
        await page.locator('#error').isVisible(),
        false,
        'Player reported a runtime fault',
      );
      stage = 'ready_screenshot';
      await capture('ready');
      // Consume Rust's live layout report at each viewport after the host has
      // rendered the resize. A passing authored layout alone misses startup UI.
      row.ui = [];
      for (const [width, height] of policy.viewports) {
        stage = `layout_${width}x${height}`;
        await page.setViewportSize({ width, height });
        const before = await page.evaluate(() => enginePlayer.progress().frames);
        await page.waitForFunction(
          (frames) => enginePlayer.progress().frames >= frames + 2,
          before,
          poll,
        );
        const layout = await page.evaluate(() => enginePlayer.uiState());
        const check = checkLayout(layout, policy);
        row.ui.push({ viewport: [width, height], layout, ...check });
        await capture(`ui-${width}x${height}`);
      }
      stage = 'layout';
      assert(
        row.ui.every((check) => check.passed),
        'Live UI diagnostics failed; inspect backend.ui in report.json',
      );
      await page.setViewportSize({ width: 1280, height: 800 });
      const resized = await page.evaluate(() => enginePlayer.progress().frames);
      await page.waitForFunction(
        (frames) => enginePlayer.progress().frames >= frames + 2,
        resized,
        poll,
      );
      if (hook) {
        stage = 'game_check';
        row.game = await withTimeout(
          hook.check({ page, backend, output }),
          timeout,
          'Game browser check',
        );
        assert.notEqual(row.game?.passed, false, 'Game browser hook reported failure');
      }
      stage = 'final_state';
      row.player = await page.evaluate(() => enginePlayer.report());
      assert.equal(row.player.build_id, report.build_id, 'Game check ended on a different build');
      assert.equal(
        row.player.backend?.backend,
        row.ready.backend,
        'Game check changed renderer backend',
      );
      const snapshot = await page.evaluate(() => enginePlayer.snapshot());
      assert(!snapshot.fault, 'Simulation faulted');
      assert.equal(
        await page.locator('#error').isVisible(),
        false,
        'Player reported a runtime fault',
      );
      assert.deepEqual(row.errors, [], 'Browser exceptions or network failures');
      await writeFile(resolve(output, `${backend}-snapshot.json`), JSON.stringify(snapshot));
      stage = 'final_screenshot';
      await capture('final');
      row.passed = true;
    } catch (error) {
      row.failed_stage = stage;
      row.error = String(error);
      await page
        .screenshot({ path: resolve(output, `${backend}-failure.png`), timeout: 5000 })
        .catch(() => {});
    } finally {
      page.removeAllListeners('requestfailed');
      page.removeAllListeners('response');
      page.removeAllListeners('pageerror');
      await context.close();
    }
  }
  assert.deepEqual(server.integrityErrors, [], 'Export asset integrity failure');
  report.passed = report.backends.every((row) => row.passed);
} catch (error) {
  report.error = String(error);
} finally {
  await browser?.close();
  if (server) {
    report.requests = server.requests;
    await server.close();
  }
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
if (!report.passed) process.exitCode = 1;
