// Exercise the real shipped player through physical controls and its IndexedDB
// save UI. The measurement bridge is read-only; this harness adds no game hooks.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const options = argumentsMap();
assert.ok(
  options.has('package') && options.has('output'),
  'Use --package EXPORTED_DIRECTORY --game signal|tactics --output NEW_DIRECTORY',
);
const game = String(options.get('game') || 'signal');
assert.ok(['signal', 'tactics'].includes(game));
const directory = resolve(String(options.get('package')));
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json'), 'utf8'));
assert.equal(manifest.package_kind, 'standalone_player');
const emitter =
  game === 'signal'
    ? '30000000-0000-4000-8000-000000000991'
    : '20000000-0000-4000-8000-000000000990';
const active = (snapshot) => snapshot.active || snapshot;
const particles = (snapshot) =>
  active(snapshot).scene.entities[emitter]?.components['engine.particle_state@1'];
const snapshot = (page) => page.evaluate(() => window.enginePlayer.snapshot());
const report = {
  format: 'game-effects-export-browser-v1',
  game,
  package: directory,
  build_id: manifest.application_build?.build_id,
  scene_revision: manifest.scene_revision,
  scope:
    'Physical keyboard controls, real renderer, UI save/load and IndexedDB reload durability; no gameplay mutation bridge',
  passed: false,
  runs: [],
};
const record = async (name, value) =>
  writeFile(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
let browser, server;

async function ready(page) {
  await page.waitForFunction(() => Boolean(window.enginePlayer), null, { timeout: 120000 });
  await withTimeout(
    page.evaluate(() => window.enginePlayer.ready),
    120000,
    'Exported player ready',
  );
}

async function press(page, key) {
  const tick = await page.evaluate(() => window.enginePlayer.progress().tick);
  await page.keyboard.down(key);
  try {
    await page.waitForFunction((tick) => window.enginePlayer.progress().tick >= tick + 2, tick, {
      timeout: 10000,
    });
  } finally {
    await page.keyboard.up(key);
  }
  const released = await page.evaluate(() => window.enginePlayer.progress().tick);
  await page.waitForFunction((tick) => window.enginePlayer.progress().tick >= tick + 2, released, {
    timeout: 10000,
  });
}

async function captureEffect(page) {
  await page.locator('#canvas').focus();
  if (game === 'tactics') {
    await press(page, 'q');
    assert.equal(
      active(await snapshot(page)).resources['tactics.state@1'].selected,
      '20000000-0000-4000-8000-000000000101',
    );
    for (let count = 0; count < 2; count++) await press(page, 'ArrowRight');
    await press(page, 'Enter');
    assert.deepEqual(
      active(await snapshot(page)).scene.entities['20000000-0000-4000-8000-000000000101']
        .components['engine.grid_occupant@1'].cell,
      [4, 6],
    );
    for (let count = 0; count < 3; count++) await press(page, 'ArrowRight');
  }
  const key = game === 'signal' ? 'w' : 'Enter';
  await page.keyboard.down(key);
  try {
    await page.waitForFunction(
      (emitter) => {
        const complete = window.enginePlayer.snapshot();
        const state = complete.active || complete;
        return (
          state.scene.entities[emitter]?.components['engine.particle_state@1']?.particles.length > 0
        );
      },
      emitter,
      { timeout: 15000 },
    );
    await page.locator('#pause').click();
  } finally {
    await page.keyboard.up(key);
  }
  const saved = await snapshot(page);
  assert.ok(particles(saved)?.particles.length > 0, 'Pause retained a live gameplay effect');
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
  return saved;
}

async function load(page, slot) {
  await page.locator('#save-slot').fill(slot);
  await page.locator('#load').click();
  await page.waitForFunction(
    () => document.querySelector('#save-status').textContent.startsWith('Loaded'),
    null,
    { timeout: 15000 },
  );
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
  assert.equal(await page.locator('#save-status').getAttribute('data-error'), 'false');
}

async function runBackend(backend) {
  const run = { backend, passed: false, errors: [], console_errors: [] };
  report.runs.push(run);
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    deviceScaleFactor: 1,
  });
  const page = await context.newPage();
  page.on('pageerror', (error) => run.errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error' && !message.location().url.endsWith('/favicon.ico'))
      run.console_errors.push(message.text());
  });
  try {
    const url = new URL(server.url);
    url.searchParams.set('backend', backend);
    url.searchParams.set('measure', '1');
    await page.goto(url.href, { waitUntil: 'domcontentloaded' });
    await ready(page);
    const observed = await page.evaluate(() => window.enginePlayer.report());
    assert.equal(observed.build_id, manifest.application_build.build_id);
    assert.equal(observed.scene_revision, manifest.scene_revision);
    assert.equal(observed.backend.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
    run.renderer = observed.backend;
    const saved = await captureEffect(page);
    run.saved_tick = active(saved).tick;
    run.live_particles = particles(saved).particles.length;
    await page.evaluate(
      () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
    );
    run.particle_render = await page.evaluate(() => window.enginePlayer.report().backend.particles);
    assert.ok(
      run.particle_render.active_count > 0,
      'Exported renderer receives live particle instances',
    );
    assert.ok(
      run.particle_render.active_count >
        run.particle_render.hidden_count + run.particle_render.culled_count,
      'At least one gameplay particle is admitted for drawing',
    );
    if (game === 'signal') assert.ok(run.particle_render.billboard_batch_count > 0);
    await record(`${backend}-saved-state.json`, saved);
    await page.screenshot({
      path: resolve(output, `${backend}-active-effect.png`),
      fullPage: true,
    });
    const slot = `effect_${game}_${randomUUID().slice(0, 8)}`;
    await page.locator('#save-slot').fill(slot);
    await page.locator('#save').click();
    await page.waitForFunction(
      () => document.querySelector('#save-status').textContent.startsWith('Saved'),
      null,
      { timeout: 15000 },
    );
    assert.deepEqual(await snapshot(page), saved, 'Saving must preserve every state field');

    const before = await page.evaluate(() => window.enginePlayer.progress().tick);
    await page.locator('#pause').click();
    await page.waitForFunction((tick) => window.enginePlayer.progress().tick >= tick + 80, before, {
      timeout: 20000,
    });
    await page.locator('#pause').click();
    assert.notDeepEqual(await snapshot(page), saved, 'Playback advanced before load');
    await load(page, slot);
    assert.deepEqual(
      await snapshot(page),
      saved,
      'UI load restores the complete active-effect save',
    );

    await page.reload({ waitUntil: 'domcontentloaded' });
    await ready(page);
    await load(page, slot);
    const restored = await snapshot(page);
    assert.deepEqual(
      restored,
      saved,
      'IndexedDB save survives reload with exact particle/game state',
    );
    await record(`${backend}-reloaded-state.json`, restored);
    await page.screenshot({
      path: resolve(output, `${backend}-reloaded-effect.png`),
      fullPage: true,
    });
    assert.equal(await page.locator('#error').isVisible(), false);
    assert.deepEqual(run.errors, []);
    assert.deepEqual(run.console_errors, []);
    run.checks = [
      'physical gameplay effect',
      'live particles admitted by the shipped renderer',
      'paused active particles',
      'UI save/load',
      'full snapshot equality',
      'durable IndexedDB reload',
      'requested renderer backend',
    ];
    run.passed = true;
  } catch (error) {
    run.failure = String(error.stack || error);
    await page
      .screenshot({ path: resolve(output, `${backend}-failure.png`), fullPage: true })
      .catch(() => {});
    throw error;
  } finally {
    await context.close();
    await record('report.json', report);
  }
}

try {
  server = await staticServer(directory, { compression: false, verifyAssetHashes: true });
  browser = await launchBrowser({
    executable: options.get('executable'),
    headed: options.has('headed'),
  });
  for (const backend of ['webgpu', 'webgl']) await runBackend(backend);
  assert.deepEqual(server.integrityErrors, []);
  assert.ok(
    !server.requests.some(({ path }) => /^\/(?:api\/|app\.js|debug-panel\.js)/.test(path)),
    'Standalone package must not request development services',
  );
  report.requests = server.requests;
  report.passed = report.runs.length === 2 && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server?.close();
  await record('report.json', report);
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      game,
      output,
      runs: report.runs.map(({ backend, passed }) => ({ backend, passed })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
