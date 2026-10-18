// Reuses the SDK build: no project clone, export copy or disposable Cargo cache.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
const staging = args.has('stage');
assert(
  args.has('output') && args.has('native'),
  'Use --output NEW_DIR --native NATIVE_REPORT.json',
);
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const world = await readFile(new URL('./fixtures/world-preload.json', import.meta.url));
const material = await readFile(new URL('./fixtures/world-preload.material.json', import.meta.url));
const probe = await readFile(new URL('./fixtures/world-preload-browser.mjs', import.meta.url));
const native = JSON.parse(await readFile(resolve(String(args.get('native'))), 'utf8'));
const html =
  '<!doctype html><link rel="icon" href="data:,"><canvas width="384" height="256"></canvas><script type="module" src="/__probe.mjs"></script>';
const manifest = {
  entry_kind: 'world',
  entry_world: 'world.json',
  world_id: native.initial.world_id,
  world_revision: native.initial.world_revision,
  payloads: [{ path: 'world.json', sha256: hash(world), bytes: world.length }],
};
let browser;
const report = {
  passed: false,
  staging,
  scope:
    'Read-only prefetch, exact native/Wasm transition tape and save continuation, real GPU admission on two backends; encoded cache/GPU accounting, not process RSS or zero-hitch guarantee',
  wasm_sha256: hash(await readFile('web/pkg/engine_web_bg.wasm')),
  fixture_sha256: hash(world),
  probe_sha256: hash(probe),
  native_sha256: hash(await readFile(resolve(String(args.get('native'))))),
  host_sha256: hash(await readFile('web/player-runtime.js')),
  runs: [],
};
const server = await staticServer('web', {
  assets: 'assets',
  compression: false,
  verifyAssetHashes: true,
  routes: new Map([
    ['/__probe.html', { body: html, type: 'text/html' }],
    ['/__probe.mjs', { body: probe, type: 'text/javascript' }],
    ['/world.json', { body: world, type: 'application/json' }],
    ['/export-manifest.json', { body: JSON.stringify(manifest), type: 'application/json' }],
    [`/assets/${hash(material)}`, { body: material, type: 'application/json' }],
  ]),
});
try {
  browser = await launchBrowser();
  report.browser = browser.version();
  for (const backend of ['webgl', 'webgpu']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const delayed = '812dfab1c066f89f1c9b72f3324504e56d74f93e732364429113fef91046a018';
    const delayedRoute = (url) => new URL(url).pathname === `/assets/${delayed}`;
    let release;
    const gate = new Promise((resolve) => {
      release = resolve;
    });
    await page.route(delayedRoute, async (route) => {
      await gate;
      await route.continue().catch(() => {});
    });
    try {
      await page.goto(`${server.url}/__probe.html?backend=${backend}&stage=${staging ? 1 : 0}`);
      await page.evaluate(() => ready);
      await page.waitForFunction(() => fixture.status().cache.in_flight > 0);
      await page.evaluate(() => fixture.stepDuringLoad());
      release();
      await page.unrouteAll({ behavior: 'wait' });
      const result = await page.evaluate(() => fixture.finish());
      for (const key of ['initial', 'plan', 'final_state', 'continued'])
        assert.deepEqual(result[key], native[key], `${backend} native/Wasm ${key}`);
      assert.equal(result.memory.length, 6);
      for (let i = 2; i < result.memory.length; i++) {
        assert.deepEqual(
          result.memory[i].gpu,
          result.memory[i % 2].gpu,
          'GPU residency grows across repeated travel',
        );
        assert.equal(
          result.memory[i].cache.resident_bytes,
          result.memory[1].cache.resident_bytes,
          'Encoded cache grows',
        );
      }
      if (staging) {
        assert(result.activeDraws > 0);
        assert(result.transitions.every((transition) => transition.imported === 0));
      } else assert(result.memory.at(-1).cache.cache_hits >= 6);
      await page.screenshot({ path: resolve(output, `${backend}.png`) });
      const invalidation = staging
        ? await page.evaluate(() => fixture.invalidateStagedTargets())
        : null;
      await page.route(delayedRoute, (route) =>
        route.fulfill({ status: 503, body: 'injected failure' }),
      );
      const failure = await page.evaluate(() => fixture.rejectTransition());
      await page.unroute(delayedRoute);
      await page.route(/\/assets\/[0-9a-f]{64}$/, async (route) => {
        await new Promise((resolve) => setTimeout(resolve, 150));
        await route.continue().catch(() => {});
      });
      const cancellation = await page.evaluate(() => fixture.cancelPrefetch());
      await page.unroute(/\/assets\/[0-9a-f]{64}$/);
      assert.deepEqual(errors, []);
      report.runs.push({ backend, ...result, invalidation, failure, cancellation });
      await page.evaluate(() => fixture.dispose());
    } finally {
      release();
      await page.close();
    }
  }
  // Exercise the shipped player wiring with its real RAF loop, not just helpers.
  const page = await browser.newPage();
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const delayed = '812dfab1c066f89f1c9b72f3324504e56d74f93e732364429113fef91046a018';
  const delayedRoute = (url) => new URL(url).pathname === `/assets/${delayed}`;
  await page.route(delayedRoute, async (route) => {
    await gate;
    await route.continue().catch(() => {});
  });
  try {
    await page.goto(`${server.url}/player.html?backend=webgl&measure=1`);
    await page.waitForFunction(
      () =>
        window.enginePlayer?.progress().preloading.phase === 'loading' &&
        enginePlayer.progress().tick > 5,
    );
    const before = await page.evaluate(() => enginePlayer.progress());
    await page.waitForFunction((tick) => enginePlayer.progress().tick > tick + 5, before.tick);
    const during = await page.evaluate(() => enginePlayer.progress());
    assert.equal(during.preloading.phase, 'loading');
    assert.equal(during.transition_loading, false);
    release();
    await page.waitForFunction(() => enginePlayer.progress().preloading.phase === 'ready');
    await page.waitForFunction(
      () => enginePlayer.progress().preloading.render_staging.phase === 'ready',
    );
    report.player = { before, during, after: await page.evaluate(() => enginePlayer.progress()) };
    assert(report.player.after.tick > during.tick, 'Staging froze the shipped player');
    assert.equal(report.player.after.preloading.render_staging.ready, 4);
  } finally {
    release();
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = error.stack || String(error);
  throw error;
} finally {
  const cleanup = await Promise.allSettled([browser?.close(), server.close()]);
  report.cleanup_errors = cleanup
    .filter((result) => result.status === 'rejected')
    .map((result) => String(result.reason));
  if (report.cleanup_errors.length) report.passed = false;
  await writeFile(resolve(output, 'native.json'), JSON.stringify(native, null, 2) + '\n');
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  assert.equal(report.cleanup_errors.length, 0, 'Browser/server cleanup failed');
}
console.log(
  JSON.stringify({
    passed: true,
    output,
    backends: report.runs.map((run) => run.backend),
    player: true,
  }),
);
