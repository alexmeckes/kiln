// Shipped player acceptance for continuous, textured 2D/3D effects.
import assert from 'node:assert/strict';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';
const options = argumentsMap();
assert(
  options.has('package') && options.has('output'),
  'Use --package EXPORTED_GALLERY --output NEW_DIRECTORY',
);
const directory = resolve(String(options.get('package'))),
  output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json')));
const browser = await launchBrowser(),
  server = await staticServer(directory, { verifyAssetHashes: true });
const runs = [];
try {
  for (const backend of ['webgpu', 'webgl']) {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } }),
      page = await context.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${server.url}/?backend=${backend}&measure=1`);
    await page.waitForFunction(() => window.enginePlayer);
    await withTimeout(
      page.evaluate(() => enginePlayer.ready),
      120000,
      'player ready',
    );
    await page.waitForFunction(() => enginePlayer.progress().tick >= 60);
    await page.locator('#pause').click();
    const before = await page.evaluate(() => enginePlayer.snapshot());
    const states = Object.values(before.scene.entities)
      .map((e) => e.components['engine.particle_state@1'])
      .filter(Boolean);
    assert.equal(states.length, 3);
    assert(states.every((s) => s.particles.length > 20));
    const renderer = await page.evaluate(() => enginePlayer.report().backend);
    assert.equal(renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
    assert(renderer.texture_resident_bytes > 0, 'The exported atlas was imported');
    await page.locator('#save-slot').fill('gallery');
    await page.locator('#save').click();
    await page.waitForFunction(() =>
      document.querySelector('#save-status').textContent.startsWith('Saved'),
    );
    await page.reload();
    await page.waitForFunction(() => window.enginePlayer);
    await withTimeout(
      page.evaluate(() => enginePlayer.ready),
      120000,
      'reloaded player',
    );
    await page.locator('#save-slot').fill('gallery');
    await page.locator('#load').click();
    await page.waitForFunction(() =>
      document.querySelector('#save-status').textContent.startsWith('Loaded'),
    );
    assert.deepEqual(
      await page.evaluate(() => enginePlayer.snapshot()),
      before,
      'Reload preserves atlas age and full effect state',
    );
    await page.screenshot({ path: resolve(output, `${backend}.png`) });
    assert.deepEqual(errors, []);
    runs.push({
      backend,
      passed: true,
      saved_tick: before.tick,
      live: states.map((s) => s.particles.length),
      renderer,
    });
    await context.close();
  }
  assert.deepEqual(server.integrityErrors, []);
  assert(!server.requests.some((r) => r.path?.startsWith('/api/')));
} finally {
  await browser.close();
  await server.close();
}
const report = {
  passed: true,
  scope: 'standalone player, shipped atlas, complete active-effect save and IndexedDB page reload',
  scene_revision: manifest.scene_revision,
  runs,
  requests: server.requests,
};
await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ passed: true, output, runs: runs.length }));
