// Existing camera fixture: actual DOM pixels, viewport projection and exact saves.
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
const document =
  '<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>body{margin:0;display:block}canvas{display:block;width:640px;height:360px}</style><canvas width="640" height="360"></canvas><script type="module" src="/__camera.mjs"></script>';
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
      viewport: { width: 1000, height: 700 },
      deviceScaleFactor: 1,
    });
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`${server.url}/__camera.html?backend=${backend}`);
    await withTimeout(
      page.waitForFunction(() => window.ready === true),
      60000,
      'World UI initialization',
    );
    const observations = [];
    for (const [width, height, pan] of [
      [640, 360, 0],
      [320, 240, 0],
      [960, 540, 0],
      [640, 360, 0.15],
    ]) {
      const result = await page.evaluate(
        ([w, h, p]) => window.captureWorldUi(w, h, p),
        [width, height, pan],
      );
      assert.equal(result.continuation, true);
      assert.equal(result.checkpoint_readonly, true);
      assert.equal(result.root.progress.fraction, 0.25);
      assert.equal(result.child.progress.fraction, 0.5);
      assert.ok(result.text.includes('World label'));
      assert.ok(Math.abs(result.rect[0] - (result.projected[0] * width - 80)) < 0.02);
      assert.ok(Math.abs(result.rect[1] - (result.projected[1] * height - 52)) < 0.02);
      assert.equal(result.root.visible, true);
      assert.equal(result.child.visible, true);
      const capture = await page.screenshot({
        path: resolve(output, `${backend}-${width}-${height}-${pan}.png`),
      });
      const pixels = await page.evaluate(
        async ({ png, rect }) => {
          const bitmap = await createImageBitmap(
            await (await fetch('data:image/png;base64,' + png)).blob(),
          );
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height),
            context = canvas.getContext('2d');
          context.drawImage(bitmap, 0, 0);
          const pixel = (x, y) => [
            ...context.getImageData(Math.floor(x), Math.floor(y), 1, 1).data,
          ];
          const values = {
            fill: pixel(rect[0] + 5, rect[1] + 35),
            track: pixel(rect[0] + 120, rect[1] + 35),
          };
          const text = context.getImageData(
            Math.ceil(rect[0] + 4),
            Math.ceil(rect[1] + 4),
            152,
            32,
          ).data;
          values.text_pixels = 0;
          for (let index = 0; index < text.length; index += 4) {
            if (
              text[index] > 200 &&
              text[index + 1] > 200 &&
              text[index + 2] > 200 &&
              text[index + 3] > 200
            )
              values.text_pixels++;
          }
          bitmap.close();
          return values;
        },
        { png: capture.toString('base64'), rect: result.rect },
      );
      assert.deepEqual(pixels.fill, [255, 0, 0, 255]);
      assert.deepEqual(pixels.track, [0, 0, 255, 255]);
      assert.ok(
        pixels.text_pixels > 8,
        'Measured world-label glyphs paint inside the projected root',
      );
      observations.push({ ...result, pixels });
    }
    assert.notEqual(
      observations[0].rect[0],
      observations[3].rect[0],
      'Stationary target follows the rendered camera pan',
    );
    assert.deepEqual(errors, []);
    report.runs.push({ backend, passed: true, observations });
    await page.close();
  }
  report.passed = true;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
