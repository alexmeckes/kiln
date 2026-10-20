// Small authored-camera fixture using the current SDK runtime and real GPU backends.
import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY');
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const document = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<style>body{margin:0}canvas{display:block;width:640px;height:360px}</style>
<canvas id="canvas" width="640" height="360"></canvas><script type="module" src="/__camera.mjs"></script>`;
const server = await staticServer(resolve(root, 'web'), {
  routes: new Map([
    ['/__camera.html', { body: document, type: 'text/html' }],
    [
      '/__camera.mjs',
      {
        body: await readFile(resolve(root, 'scripts/fixtures/follow-camera.mjs')),
        type: 'text/javascript',
      },
    ],
  ]),
});
let browser;
const report = { passed: false, runs: [] };
try {
  browser = await launchBrowser({});
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({
      viewport: { width: 640, height: 360 },
      deviceScaleFactor: 1,
    });
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`${server.url}/__camera.html?backend=${backend}`);
    await withTimeout(
      page.waitForFunction(() => window.ready === true),
      60000,
      'Camera initialization',
    );
    const observations = [];
    for (const projection of ['orthographic', 'perspective']) {
      for (const distance of [7, 30]) {
        const result = await page.evaluate(
          ([projection, distance]) => window.capture(projection, distance),
          [projection, distance],
        );
        assert.equal(result.camera.projection, projection);
        assert.equal(result.camera.distance, distance);
        assert.equal(result.camera.ortho_height, 18);
        assert.ok(result.frame_count > 0);
        await page.screenshot({
          path: resolve(output, `${backend}-${projection}-${distance}.png`),
        });
        observations.push(result);
      }
    }
    // Orthographic footprint is independent of eye distance; perspective is not.
    assert.ok(Math.abs(observations[0].ground[0] - 8) < 0.001);
    assert.ok(Math.abs(observations[0].ground[0] - observations[1].ground[0]) < 0.001);
    assert.ok(Math.abs(observations[2].ground[0] - observations[3].ground[0]) > 1);
    assert.deepEqual(errors, []);
    report.runs.push({ backend, observations, passed: true });
    await page.close();
  }
  report.passed = true;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
