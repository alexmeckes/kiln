import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert(args.has('output'), 'Use --output NEW_DIRECTORY');
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const routes = new Map([
  [
    '/proof.html',
    {
      type: 'text/html',
      body: '<!doctype html><style>body{margin:0}canvas{display:block}</style><link rel="icon" href="data:,"><canvas width="640" height="480"></canvas><script type="module" src="/probe.mjs"></script>',
    },
  ],
  [
    '/probe.mjs',
    {
      type: 'text/javascript',
      body: await readFile('scripts/fixtures/lighting-expansion-browser.mjs'),
    },
  ],
]);
const server = await staticServer('web', { routes });
let browser;
const report = {
  passed: false,
  wasm_sha256: createHash('sha256')
    .update(await readFile('web/pkg/engine_web_bg.wasm'))
    .digest('hex'),
  backends: [],
};
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 640, height: 480 } });
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(`${server.url}/proof.html?backend=${backend}`);
    const result = await page.evaluate(() => ready);
    assert.equal(result.passed, true);
    assert.deepEqual(errors, []);
    await page.locator('canvas').screenshot({ path: resolve(output, `${backend}.png`) });
    report.backends.push({ backend, ...result });
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  await browser?.close();
  await server.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
